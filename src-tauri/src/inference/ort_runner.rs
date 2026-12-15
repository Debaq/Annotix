//! Inferencia ONNX nativa usando el crate `ort` (ONNX Runtime).
//!
//! Soporta auto-detección del formato de salida:
//! - YOLOv8/v9/v11/v12: [batch, 4+C(+extra), N] transpuesto, sin objectness
//! - YOLOv5/v6/v7:      [batch, N, 5+C] con objectness
//! - YOLOv10:            [batch, max_det, 6] end-to-end (xyxy, sin NMS)
//! - Clasificación:      [batch, C] scores por clase
//!
//! Tasks soportadas: detect, segment (→polygon), obb, pose, classify

use ort::session::builder::{GraphOptimizationLevel, SessionBuilder};
use ort::session::Session;
use ort::value::Tensor;

// ─── Session Builder Config ─────────────────────────────────────────────────

/// Configura un `SessionBuilder` con graph opt Level3, intra_threads=cores y EPs
/// según las features de compilación (cuda/tensorrt/directml/coreml). CPU
/// siempre se agrega como fallback — si un EP GPU no está disponible en runtime,
/// ORT cae automáticamente a CPU.
#[allow(clippy::vec_init_then_push)]
pub fn configure_builder(mut builder: SessionBuilder) -> Result<SessionBuilder, String> {
    builder = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| format!("Error set opt level: {e}"))?
        .with_intra_threads(num_cpus::get())
        .map_err(|e| format!("Error set intra_threads: {e}"))?;

    // Los push están detrás de cfg(feature), así que vec![] no aplica aquí.
    #[allow(unused_mut)]
    let mut eps: Vec<ort::execution_providers::ExecutionProviderDispatch> = Vec::new();
    #[cfg(feature = "tensorrt")]
    eps.push(ort::execution_providers::TensorRTExecutionProvider::default().build());
    #[cfg(feature = "cuda")]
    eps.push(ort::execution_providers::CUDAExecutionProvider::default().build());
    #[cfg(feature = "directml")]
    eps.push(ort::execution_providers::DirectMLExecutionProvider::default().build());
    #[cfg(feature = "coreml")]
    eps.push(ort::execution_providers::CoreMLExecutionProvider::default().build());
    eps.push(ort::execution_providers::CPUExecutionProvider::default().build());

    builder = builder
        .with_execution_providers(eps)
        .map_err(|e| format!("Error registering EPs: {e}"))?;
    Ok(builder)
}

/// Crea un builder ya configurado (helper para call sites).
pub fn new_configured_builder() -> Result<SessionBuilder, String> {
    let b = Session::builder().map_err(|e| format!("Error creando session builder: {e}"))?;
    configure_builder(b)
}

// ─── Fast Preprocess (SIMD resize via fast_image_resize) ────────────────────

/// Redimensiona RGB8 a `dst_w x dst_h` con fast_image_resize (SIMD, bilinear).
fn resize_rgb8(src: image::RgbImage, dst_w: u32, dst_h: u32) -> Result<Vec<u8>, String> {
    use fast_image_resize as fir;
    use fir::images::Image as FirImage;

    let (sw, sh) = (src.width(), src.height());
    if (sw, sh) == (dst_w, dst_h) {
        return Ok(src.into_raw());
    }
    let src = FirImage::from_vec_u8(sw, sh, src.into_raw(), fir::PixelType::U8x3)
        .map_err(|e| format!("fir src: {e}"))?;
    let mut dst = FirImage::new(dst_w, dst_h, fir::PixelType::U8x3);
    let mut resizer = fir::Resizer::new();
    let opts = fir::ResizeOptions::new()
        .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Bilinear));
    resizer
        .resize(&src, &mut dst, &opts)
        .map_err(|e| format!("fir resize: {e}"))?;
    Ok(dst.into_vec())
}

/// Cómo se llevó una imagen al tensor cuadrado de entrada del modelo.
///
/// Un píxel `(u, v)` de la imagen original cae en `(u·scale + pad_x,
/// v·scale + pad_y)` del tensor. En letterbox los `pad` son el relleno; en el
/// recorte central de clasificación son negativos.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Encuadre {
    pub orig_w: u32,
    pub orig_h: u32,
    pub size: u32,
    pub scale: f64,
    pub pad_x: f64,
    pub pad_y: f64,
}

/// Valor del relleno del letterbox de Ultralytics.
const GRIS_LETTERBOX: u8 = 114;

/// Letterbox de Ultralytics: escala uniforme al lado largo y relleno gris
/// centrado. Es lo que ve el modelo al entrenar y al predecir desde `.pt`.
/// Para clasificación, Ultralytics escala el lado corto y recorta al centro.
pub fn calcular_encuadre(orig_w: u32, orig_h: u32, size: u32, clasificacion: bool) -> Encuadre {
    let (w, h, s) = (orig_w as f64, orig_h as f64, size as f64);
    if clasificacion {
        let scale = s / w.min(h);
        let (new_w, new_h) = ((w * scale).round(), (h * scale).round());
        Encuadre {
            orig_w,
            orig_h,
            size,
            scale,
            pad_x: -((new_w - s) / 2.0).round(),
            pad_y: -((new_h - s) / 2.0).round(),
        }
    } else {
        let scale = (s / w).min(s / h);
        let (new_w, new_h) = ((w * scale).round(), (h * scale).round());
        Encuadre {
            orig_w,
            orig_h,
            size,
            scale,
            pad_x: ((s - new_w) / 2.0 - 0.1).round(),
            pad_y: ((s - new_h) / 2.0 - 0.1).round(),
        }
    }
}

/// Lleva la imagen a un lienzo `size x size` RGB8 según el encuadre.
fn encuadrar_rgb8(rgb: image::RgbImage, enc: &Encuadre) -> Result<Vec<u8>, String> {
    let size = enc.size as usize;
    let new_w = ((enc.orig_w as f64 * enc.scale).round() as u32).max(1);
    let new_h = ((enc.orig_h as f64 * enc.scale).round() as u32).max(1);
    let escalada = resize_rgb8(rgb, new_w, new_h)?;
    let (nw, nh) = (new_w as i64, new_h as i64);
    let (ox, oy) = (enc.pad_x as i64, enc.pad_y as i64);

    let mut lienzo = vec![GRIS_LETTERBOX; size * size * 3];
    for y in 0..size as i64 {
        let sy = y - oy;
        if sy < 0 || sy >= nh {
            continue;
        }
        let x0 = ox.max(0);
        let x1 = (ox + nw).min(size as i64);
        if x1 <= x0 {
            continue;
        }
        let src_ini = ((sy * nw + (x0 - ox)) * 3) as usize;
        let dst_ini = ((y * size as i64 + x0) * 3) as usize;
        let largo = ((x1 - x0) * 3) as usize;
        lienzo[dst_ini..dst_ini + largo].copy_from_slice(&escalada[src_ini..src_ini + largo]);
    }
    Ok(lienzo)
}

/// Devuelve las detecciones, que el parser entrega normalizadas al tensor de
/// entrada, a coordenadas normalizadas de la imagen original. Las cajas de ejes
/// alineados se recortan al borde extremo por extremo; las que quedan fuera se
/// descartan. Las OBB conservan su tamaño: recortarlas cambiaría el ángulo.
pub fn deshacer_encuadre(detections: Vec<Detection>, enc: &Encuadre) -> Vec<Detection> {
    let s = enc.size as f64;
    let (ow, oh) = (enc.orig_w as f64, enc.orig_h as f64);
    let fx = |u: f64| (u * s - enc.pad_x) / enc.scale / ow;
    let fy = |v: f64| (v * s - enc.pad_y) / enc.scale / oh;
    let sw = |d: f64| d * s / enc.scale / ow;
    let sh = |d: f64| d * s / enc.scale / oh;

    detections
        .into_iter()
        .filter_map(|mut det| {
            if det.angle.is_some() {
                det.x = fx(det.x);
                det.y = fy(det.y);
                det.width = sw(det.width);
                det.height = sh(det.height);
                let (cx, cy) = (det.x + det.width / 2.0, det.y + det.height / 2.0);
                if !(0.0..=1.0).contains(&cx) || !(0.0..=1.0).contains(&cy) {
                    return None;
                }
            } else {
                let x1 = fx(det.x).clamp(0.0, 1.0);
                let y1 = fy(det.y).clamp(0.0, 1.0);
                let x2 = fx(det.x + det.width).clamp(0.0, 1.0);
                let y2 = fy(det.y + det.height).clamp(0.0, 1.0);
                if x2 - x1 <= 0.0 || y2 - y1 <= 0.0 {
                    return None;
                }
                det.x = x1;
                det.y = y1;
                det.width = x2 - x1;
                det.height = y2 - y1;
            }
            if let Some(kpts) = det.keypoints.as_mut() {
                for k in kpts.iter_mut() {
                    k.x = fx(k.x).clamp(0.0, 1.0);
                    k.y = fy(k.y).clamp(0.0, 1.0);
                }
            }
            if let Some(poly) = det.polygon.as_mut() {
                for p in poly.iter_mut() {
                    *p = (fx(p.0).clamp(0.0, 1.0), fy(p.1).clamp(0.0, 1.0));
                }
            }
            Some(det)
        })
        .collect()
}

// ─── Types ──────────────────────────────────────────────────────────────────

/// Resultado de una detección con campos opcionales según task
#[derive(Debug, Clone)]
pub struct Detection {
    pub class_id: usize,
    pub confidence: f64,
    /// Coordenadas normalizadas (0..1), top-left + size
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// OBB: ángulo de rotación en radianes
    pub angle: Option<f64>,
    /// Pose: keypoints [(x_norm, y_norm, confidence), ...]
    pub keypoints: Option<Vec<Keypoint>>,
    /// Segmentación: polygon points [(x_norm, y_norm), ...]
    pub polygon: Option<Vec<(f64, f64)>>,
}

#[derive(Debug, Clone)]
pub struct Keypoint {
    pub x: f64,
    pub y: f64,
    pub confidence: f64,
}

/// Resultado de clasificación
#[derive(Debug, Clone)]
pub struct Classification {
    pub class_id: usize,
    pub confidence: f64,
}

/// Resultado unificado de inferencia
#[derive(Debug, Clone)]
pub enum InferenceResult {
    Detections(Vec<Detection>),
    Classifications(Vec<Classification>),
}

/// Formatos de salida ONNX reconocidos
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OutputFormat {
    /// YOLOv8/v9/v11/v12: [batch, features, anchors] transpuesto, sin objectness
    YoloV8,
    /// YOLOv5/v6/v7: [batch, anchors, 5+C] con objectness score
    YoloV5,
    /// YOLOv10/YOLO26: [batch, max_det, 6] end-to-end sin NMS
    YoloV10,
    /// Multi-output: tensores separados para boxes, scores, labels
    /// (SSD, EfficientDet, Faster R-CNN, DETR exportados por TF/PyTorch)
    MultiOutput,
    /// Clasificación: [batch, C]
    Classification,
}

impl OutputFormat {
    pub fn from_hint(hint: &str) -> Option<Self> {
        match hint.to_lowercase().replace(['-', '_'], "").as_str() {
            "yolov8" | "v8" | "yolov9" | "v9" | "yolov11" | "v11" | "yolov12" | "v12" | "yolo8"
            | "yolo9" | "yolo11" | "yolo12" => Some(Self::YoloV8),
            "yolov5" | "v5" | "yolov6" | "v6" | "yolov7" | "v7" | "yolo5" | "yolo6" | "yolo7" => {
                Some(Self::YoloV5)
            }
            // YOLOv10 y YOLO26 end-to-end comparten formato [N, 300, 6]
            "yolov10" | "v10" | "yolo10" | "yolov26" | "v26" | "yolo26" => Some(Self::YoloV10),
            // Multi-output: SSD, EfficientDet, Faster R-CNN, etc.
            "ssd" | "efficientdet" | "fasterrcnn" | "rcnn" | "retinanet" | "multioutput"
            | "multi" | "tfod" | "detr" => Some(Self::MultiOutput),
            "classification" | "classify" | "cls" => Some(Self::Classification),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::YoloV8 => "YOLOv8+",
            Self::YoloV5 => "YOLOv5/v7",
            Self::YoloV10 => "YOLOv10/YOLO26 (end-to-end)",
            Self::MultiOutput => "Multi-output (SSD/EfficientDet/RCNN)",
            Self::Classification => "Classification",
        }
    }
}

// ─── Model Loading ──────────────────────────────────────────────────────────

pub fn load_model(model_path: &str) -> Result<Session, String> {
    new_configured_builder()?
        .commit_from_file(model_path)
        .map_err(|e| format!("Error cargando modelo ONNX: {e}"))
}

/// Inspecciona un ONNX y devuelve info para auto-configurar clases.
/// Retorna (num_classes, class_names_from_metadata, input_size, output_format_hint).
/// Intenta leer `names` de metadata custom (ultralytics) y, si falla, infiere nc
/// del output shape.
pub fn inspect_onnx(model_path: &str) -> Result<OnnxInspection, String> {
    let session = load_model(model_path)?;

    // Metadata custom (ultralytics guarda "names" como dict Python-like)
    let mut class_names_meta: Option<Vec<String>> = None;
    if let Ok(meta) = session.metadata() {
        if let Some(raw) = meta.custom("names") {
            class_names_meta = parse_names_metadata(&raw);
        }
    }

    // Input size del primer input tensor (dim HxW). Shape típica: [N, C, H, W]
    let input_size = tamano_entrada(&session);

    // Output shape del primer output
    let output_shape: Vec<i64> = session
        .outputs()
        .first()
        .and_then(|out| {
            let shape = out.dtype().tensor_shape()?;
            let dims: &[i64] = shape;
            Some(dims.to_vec())
        })
        .unwrap_or_default();

    let (nc_inferred, format_hint) = infer_nc_from_shape(&output_shape);

    Ok(OnnxInspection {
        num_classes: class_names_meta.as_ref().map(|v| v.len()).or(nc_inferred),
        class_names: class_names_meta,
        input_size,
        output_format: format_hint,
    })
}

pub struct OnnxInspection {
    pub num_classes: Option<usize>,
    pub class_names: Option<Vec<String>>,
    pub input_size: Option<u32>,
    pub output_format: Option<String>,
}

/// Parsea metadata "names": acepta JSON `{"0":"a","1":"b"}`, lista `["a","b"]`,
/// o el formato Python de ultralytics `{0: 'a', 1: 'b'}`.
fn parse_names_metadata(raw: &str) -> Option<Vec<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Intento JSON directo
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return json_value_to_names(&val);
    }

    // Formato de Python (`repr` de un dict o lista). Antes se cambiaban todas
    // las `'` por `"`, y un nombre con apóstrofo ("Crohn's") rompía el parseo:
    // el modelo caía a `class_N` sin avisar.
    parse_python_names(trimmed)
}

/// Lee el `repr` de Python de `{0: 'a', 1: "b's"}` o `['a', 'b']`.
fn parse_python_names(raw: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    let saltar = |i: &mut usize| {
        while *i < chars.len() && chars[*i].is_whitespace() {
            *i += 1;
        }
    };
    let cadena = |i: &mut usize| -> Option<String> {
        let q = *chars.get(*i)?;
        if q != '\'' && q != '"' {
            return None;
        }
        *i += 1;
        let mut out = String::new();
        loop {
            let c = *chars.get(*i)?;
            *i += 1;
            if c == q {
                return Some(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let e = *chars.get(*i)?;
            *i += 1;
            match e {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'x' | 'u' | 'U' => {
                    let n = match e {
                        'x' => 2,
                        'u' => 4,
                        _ => 8,
                    };
                    let hex: String = chars.get(*i..*i + n)?.iter().collect();
                    *i += n;
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                otro => out.push(otro),
            }
        }
    };

    saltar(&mut i);
    let (cierra, es_dict) = match chars.get(i)? {
        '{' => ('}', true),
        '[' => (']', false),
        _ => return None,
    };
    i += 1;
    let mut pares: Vec<(usize, String)> = Vec::new();
    loop {
        saltar(&mut i);
        if *chars.get(i)? == cierra {
            break;
        }
        let idx = if es_dict {
            let ini = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let k: usize = chars[ini..i].iter().collect::<String>().parse().ok()?;
            saltar(&mut i);
            if *chars.get(i)? != ':' {
                return None;
            }
            i += 1;
            saltar(&mut i);
            k
        } else {
            pares.len()
        };
        pares.push((idx, cadena(&mut i)?));
        saltar(&mut i);
        match *chars.get(i)? {
            ',' => i += 1,
            c if c == cierra => break,
            _ => return None,
        }
    }
    if pares.is_empty() {
        return None;
    }
    pares.sort_by_key(|(k, _)| *k);
    Some(pares.into_iter().map(|(_, n)| n).collect())
}

fn json_value_to_names(val: &serde_json::Value) -> Option<Vec<String>> {
    match val {
        serde_json::Value::Array(arr) => Some(
            arr.iter()
                .map(|v| v.as_str().unwrap_or("").to_string())
                .collect(),
        ),
        serde_json::Value::Object(obj) => {
            let mut pairs: Vec<(usize, String)> = obj
                .iter()
                .filter_map(|(k, v)| {
                    let idx = k.parse::<usize>().ok()?;
                    let name = v.as_str()?.to_string();
                    Some((idx, name))
                })
                .collect();
            pairs.sort_by_key(|(i, _)| *i);
            if pairs.is_empty() {
                None
            } else {
                Some(pairs.into_iter().map(|(_, n)| n).collect())
            }
        }
        _ => None,
    }
}

/// Infiere num_classes del shape del output primero. Retorna (nc, format_hint).
fn infer_nc_from_shape(shape: &[i64]) -> (Option<usize>, Option<String>) {
    // Solo dims concretas (>0) son útiles
    let dims: Vec<i64> = shape.to_vec();
    match dims.len() {
        2 => {
            // Clasificación [N, C]
            if dims[1] > 0 {
                return (Some(dims[1] as usize), Some("classification".to_string()));
            }
        }
        3 => {
            // [N, A, B]. v8: A=4+nc y A<B (transpuesto). v5/v8-no-trans: B=5+nc/4+nc y B<A.
            let a = dims[1];
            let b = dims[2];
            if a > 0 && b > 0 {
                // YOLOv10: [_, max_det, 6]
                if b == 6 && (10..=2000).contains(&a) {
                    return (None, Some("yolov10".to_string()));
                }
                if a < b && a >= 5 {
                    // v8 transpuesto: nc = a - 4 (si sin extras)
                    return (Some((a - 4) as usize), Some("yolov8".to_string()));
                }
                if b < a && b >= 5 {
                    // Ambiguo v5 (nc=b-5) vs v8-no-transpuesto (nc=b-4). Ultralytics exporta
                    // v8 por defecto; asumir v8.
                    return (Some((b - 4) as usize), Some("yolov8".to_string()));
                }
            }
        }
        _ => {}
    }
    (None, None)
}

// ─── Main Entry Point ───────────────────────────────────────────────────────

/// Preprocesa una imagen a tensor CHW f32 [3*size*size] listo para ORT, con
/// el encuadre que hay que deshacer en las coordenadas de salida. Las
/// dimensiones salen del mismo buffer descifrado y decodificado.
/// Pensado para ejecutarse en thread productor (overlap con session.run).
pub fn preprocess_image(
    image_path: &str,
    input_size: u32,
    clasificacion: bool,
) -> Result<(Vec<f32>, Encuadre), String> {
    let img = crate::store::io::abrir_imagen(std::path::Path::new(image_path))?;
    let rgb = img.to_rgb8();
    if rgb.width() == 0 || rgb.height() == 0 {
        return Err("Imagen vacía".to_string());
    }
    let enc = calcular_encuadre(rgb.width(), rgb.height(), input_size, clasificacion);
    Ok((tensor_chw(&encuadrar_rgb8(rgb, &enc)?, input_size), enc))
}

/// Pasa un lienzo RGB8 `size x size` a CHW f32 en 0..1.
fn tensor_chw(rgb_buf: &[u8], input_size: u32) -> Vec<f32> {
    let isz = input_size as usize;
    let plane = isz * isz;
    let mut input_data = vec![0.0f32; 3 * plane];
    let (r, rest) = input_data.split_at_mut(plane);
    let (g, b) = rest.split_at_mut(plane);
    for i in 0..plane {
        let o = i * 3;
        r[i] = rgb_buf[o] as f32 / 255.0;
        g[i] = rgb_buf[o + 1] as f32 / 255.0;
        b[i] = rgb_buf[o + 2] as f32 / 255.0;
    }
    input_data
}

/// Tamaño de entrada fijo del modelo (`[N, C, S, S]`), si lo declara.
pub fn tamano_entrada(session: &Session) -> Option<u32> {
    session.inputs().first().and_then(|inp| {
        let dims: &[i64] = inp.dtype().tensor_shape()?;
        if dims.len() == 4 && dims[2] > 0 && dims[2] == dims[3] {
            Some(dims[2] as u32)
        } else {
            None
        }
    })
}

/// Parámetros de una corrida de inferencia. Van juntos desde el runner hasta
/// el parser del formato concreto.
#[derive(Debug, Clone, Copy)]
pub struct InferenceParams<'a> {
    pub conf_threshold: f64,
    pub iou_threshold: f64,
    pub input_size: u32,
    pub num_classes: usize,
    pub task: &'a str,
    pub format_hint: Option<&'a str>,
}

/// Variante de `run_inference` que recibe el tensor ya preprocesado.
pub fn run_inference_prepared(
    session: &mut Session,
    input_data: Vec<f32>,
    params: InferenceParams<'_>,
) -> Result<InferenceResult, String> {
    let InferenceParams {
        conf_threshold,
        iou_threshold,
        input_size,
        num_classes,
        task,
        format_hint,
    } = params;
    let isz = input_size as usize;
    let input_tensor = Tensor::from_array(([1i64, 3, isz as i64, isz as i64], input_data))
        .map_err(|e| format!("Error creando tensor de entrada: {e}"))?;

    // ── Ejecutar modelo ─────────────────────────────────────────────────────
    let outputs = session
        .run(ort::inputs![input_tensor])
        .map_err(|e| format!("Error ejecutando inferencia: {e}"))?;

    // ── Extraer TODOS los outputs ───────────────────────────────────────────
    let mut all_outputs: Vec<(String, Vec<usize>, Vec<f32>)> = Vec::new();
    for (name, value) in outputs.iter() {
        match value.try_extract_tensor::<f32>() {
            Ok((shape, slice)) => {
                all_outputs.push((
                    name.to_string(),
                    shape.iter().map(|&d| d as usize).collect(),
                    slice.to_vec(),
                ));
            }
            Err(_) => {
                log::warn!("[ORT] Output '{}' no es float32, ignorando", name);
            }
        }
    }

    if all_outputs.is_empty() {
        return Err("Modelo no produjo salidas válidas".to_string());
    }

    log::info!(
        "[ORT] {} output(s): {}",
        all_outputs.len(),
        all_outputs
            .iter()
            .map(|(n, d, _)| format!("{}={:?}", n, d))
            .collect::<Vec<_>>()
            .join(", ")
    );

    // ── Determinar formato ──────────────────────────────────────────────────
    let format = if let Some(hint) = format_hint {
        if let Some(fmt) = OutputFormat::from_hint(hint) {
            log::info!("[ORT] Formato forzado: {} (hint='{}')", fmt.label(), hint);
            fmt
        } else {
            log::warn!("[ORT] Hint '{}' no reconocido, auto-detectando", hint);
            detect_output_format_full(&all_outputs, num_classes)?
        }
    } else {
        detect_output_format_full(&all_outputs, num_classes)?
    };

    log::info!(
        "[ORT] format={}, task={}, classes_config={}",
        format.label(),
        task,
        num_classes
    );

    let dims0 = &all_outputs[0].1;
    let data0 = &all_outputs[0].2;

    // ── Dispatch ────────────────────────────────────────────────────────────
    if task == "classify" || format == OutputFormat::Classification {
        let cls = parse_classification(data0, dims0, conf_threshold)?;
        return Ok(InferenceResult::Classifications(cls));
    }

    // Los parsers de detección indexan `[batch, a, b]`. Con un formato forzado
    // por hint la forma puede no serlo: error en vez de pánico.
    if format != OutputFormat::MultiOutput {
        if dims0.len() != 3 {
            return Err(format!(
                "El formato {} espera una salida 3D y el modelo da {:?}",
                format.label(),
                dims0
            ));
        }
        if data0.len() != dims0.iter().product::<usize>() {
            return Err(format!(
                "Salida con {} valores para la forma {:?}",
                data0.len(),
                dims0
            ));
        }
    }

    // Proto para segmentación (2do output 4D)
    let proto_owned = if all_outputs.len() > 1 && all_outputs[1].1.len() == 4 {
        Some((all_outputs[1].1.clone(), all_outputs[1].2.clone()))
    } else {
        None
    };

    let detections = match format {
        OutputFormat::YoloV8 => parse_yolov8(data0, dims0, params, proto_owned.as_ref())?,
        OutputFormat::YoloV5 => {
            parse_yolov5(data0, dims0, conf_threshold, iou_threshold, input_size)?
        }
        OutputFormat::YoloV10 => parse_yolov10(data0, dims0, conf_threshold, input_size)?,
        OutputFormat::MultiOutput => {
            parse_multi_output(&all_outputs, conf_threshold, iou_threshold, input_size)?
        }
        OutputFormat::Classification => unreachable!(),
    };

    Ok(InferenceResult::Detections(detections))
}

// ─── Format Detection ───────────────────────────────────────────────────────

/// Detecta formato considerando TODOS los outputs del modelo
fn detect_output_format_full(
    all_outputs: &[(String, Vec<usize>, Vec<f32>)],
    num_classes: usize,
) -> Result<OutputFormat, String> {
    let num_outputs = all_outputs.len();
    let dims0 = &all_outputs[0].1;

    // Multi-output: 3+ outputs con tensores separados para boxes/scores/labels
    // Patrón TF Object Detection API: boxes[1,N,4], scores[1,N], classes[1,N], num_det[1]
    // Patrón ONNX Model Zoo: boxes[1,N,4], scores[1,N,C] o similar
    if num_outputs >= 3 {
        let has_boxes = all_outputs
            .iter()
            .any(|(_, d, _)| (d.len() == 3 && d[2] == 4) || (d.len() == 2 && d[1] == 4));
        let has_scores = all_outputs
            .iter()
            .any(|(_, d, _)| d.len() == 2 || (d.len() == 3 && d[2] != 4));
        if has_boxes && has_scores {
            log::info!(
                "[ORT] {} outputs con boxes+scores separados → MultiOutput",
                num_outputs
            );
            return Ok(OutputFormat::MultiOutput);
        }
    }

    // Single-output o dual-output (YOLO seg): analizar primer tensor
    match dims0.len() {
        2 => {
            log::info!("[ORT] Output 2D {:?} → clasificación", dims0);
            Ok(OutputFormat::Classification)
        }
        3 => detect_3d_format(dims0[1], dims0[2], num_classes),
        _ => Err(format!(
            "Dimensiones no soportadas: {}D {:?}. Esperado 2D (clasificación) o 3D (detección). \
             Intenta especificar el formato manualmente.",
            dims0.len(),
            dims0
        )),
    }
}

fn detect_3d_format(dim1: usize, dim2: usize, num_classes: usize) -> Result<OutputFormat, String> {
    // YOLOv10: [batch, max_det, 6] end-to-end
    if dim2 == 6 && (10..=2000).contains(&dim1) {
        log::info!("[ORT] [_, {}, 6] → YOLOv10 end-to-end", dim1);
        return Ok(OutputFormat::YoloV10);
    }

    // Con num_classes conocido, match exacto
    if num_classes > 0 {
        let v8_detect = 4 + num_classes;
        let v5_detect = 5 + num_classes;

        // YOLOv8 transpuesto: [_, features, anchors] donde features < anchors
        if dim1 == v8_detect && dim1 < dim2 {
            log::info!(
                "[ORT] [_, {}, {}] match exacto → YOLOv8+ transpuesto",
                dim1,
                dim2
            );
            return Ok(OutputFormat::YoloV8);
        }
        // YOLOv8 con extras (obb=+1, seg=+32, pose=+K*3)
        if dim1 > v8_detect && dim1 < dim2 {
            log::info!(
                "[ORT] [_, {}, {}] → YOLOv8+ transpuesto (con extras: obb/seg/pose)",
                dim1,
                dim2
            );
            return Ok(OutputFormat::YoloV8);
        }
        // YOLOv5: [_, anchors, 5+C]
        if dim2 == v5_detect && dim1 > dim2 {
            log::info!(
                "[ORT] [_, {}, {}] match exacto → YOLOv5 (con objectness)",
                dim1,
                dim2
            );
            return Ok(OutputFormat::YoloV5);
        }
        // YOLOv8 no transpuesto: [_, anchors, 4+C]
        if dim2 == v8_detect && dim1 > dim2 {
            log::info!("[ORT] [_, {}, {}] → YOLOv8+ no transpuesto", dim1, dim2);
            return Ok(OutputFormat::YoloV8);
        }
        // YOLOv8 no transpuesto con extras
        if dim2 > v8_detect && dim1 > dim2 {
            log::info!(
                "[ORT] [_, {}, {}] → YOLOv8+ no transpuesto (con extras)",
                dim1,
                dim2
            );
            return Ok(OutputFormat::YoloV8);
        }
    }

    // Sin num_classes: heurísticas por forma
    if dim1 < dim2 && dim1 >= 5 {
        log::info!(
            "[ORT] [_, {}, {}] (features < anchors) → asumiendo YOLOv8+",
            dim1,
            dim2
        );
        return Ok(OutputFormat::YoloV8);
    }
    if dim1 > dim2 && dim2 >= 5 {
        // Podría ser v5 o v8 no transpuesto; v8 es más común
        log::info!(
            "[ORT] [_, {}, {}] (anchors > features) → asumiendo YOLOv8+ (no transpuesto)",
            dim1,
            dim2
        );
        return Ok(OutputFormat::YoloV8);
    }
    if dim1 == 1 {
        log::info!("[ORT] [_, 1, {}] → clasificación (squeeze)", dim2);
        return Ok(OutputFormat::Classification);
    }

    Err(format!(
        "Formato no reconocido para shape [_, {}, {}]. \
         Especifica el formato manualmente: yolov5, yolov8, yolov10, classification.",
        dim1, dim2
    ))
}

// ─── YOLOv8+ Parser (detect, obb, pose, segment) ───────────────────────────

fn parse_yolov8(
    data: &[f32],
    dims: &[usize],
    params: InferenceParams<'_>,
    proto: Option<&(Vec<usize>, Vec<f32>)>,
) -> Result<Vec<Detection>, String> {
    let InferenceParams {
        conf_threshold,
        iou_threshold,
        input_size,
        num_classes: num_classes_config,
        task,
        ..
    } = params;
    let (_batch, dim1, dim2) = (dims[0], dims[1], dims[2]);

    // Orientación: lado más pequeño = features
    let (num_anchors, det_len, transposed) = if dim1 < dim2 {
        (dim2, dim1, true)
    } else {
        (dim1, dim2, false)
    };
    let stride = dim2;

    if det_len < 5 {
        return Err(format!("YOLOv8: features={} < 5 mínimo", det_len));
    }

    // Determinar num_classes según task
    let (num_classes, extra_offset, extra_count) =
        resolve_v8_layout(det_len, num_classes_config, task)?;

    log::info!(
        "[ORT/YOLOv8] task={}, transposed={}, anchors={}, features={}, classes={}, extra={}",
        task,
        transposed,
        num_anchors,
        det_len,
        num_classes,
        extra_count
    );

    // Sigmoid detection
    let needs_sigmoid = sample_needs_sigmoid(data, num_anchors, 4, num_classes, stride, transposed);
    if needs_sigmoid {
        log::info!("[ORT/YOLOv8] Scores son logits, aplicando sigmoid");
    }

    let isz = input_size as f64;
    let mut detections = Vec::new();

    for i in 0..num_anchors {
        let val = |col: usize| -> f32 {
            if transposed {
                data[col * stride + i]
            } else {
                data[i * stride + col]
            }
        };

        // Mejor clase
        let (best_cls, mut best_score) =
            find_best_class(data, i, 4, num_classes, stride, transposed);
        if needs_sigmoid {
            best_score = sigmoid(best_score);
        }
        if best_score < conf_threshold {
            continue;
        }

        let cx = val(0) as f64;
        let cy = val(1) as f64;
        let w = val(2) as f64;
        let h = val(3) as f64;

        let mut det = Detection {
            class_id: best_cls,
            confidence: best_score,
            x: (cx - w / 2.0) / isz,
            y: (cy - h / 2.0) / isz,
            width: w / isz,
            height: h / isz,
            angle: None,
            keypoints: None,
            polygon: None,
        };

        // Extras según task
        match task {
            "obb" if extra_count >= 1 => {
                let angle = val(extra_offset) as f64;
                det.angle = Some(angle);
            }
            "pose" if extra_count >= 3 => {
                let num_kpts = extra_count / 3;
                let mut kpts = Vec::with_capacity(num_kpts);
                for k in 0..num_kpts {
                    let kx = val(extra_offset + k * 3) as f64 / isz;
                    let ky = val(extra_offset + k * 3 + 1) as f64 / isz;
                    let kc = val(extra_offset + k * 3 + 2) as f64;
                    kpts.push(Keypoint {
                        x: kx,
                        y: ky,
                        confidence: if needs_sigmoid { sigmoid(kc) } else { kc },
                    });
                }
                det.keypoints = Some(kpts);
            }
            "segment" if extra_count == 32 => {
                if let Some(proto) = proto {
                    let coeffs: Vec<f32> = (0..32).map(|k| val(extra_offset + k)).collect();
                    let polygon =
                        compute_mask_polygon(&coeffs, proto, MaskBox { cx, cy, w, h }, isz);
                    if let Some(pts) = polygon {
                        det.polygon = Some(pts);
                    }
                }
            }
            _ => {}
        }

        detections.push(det);
    }

    log::info!("[ORT/YOLOv8] pre-NMS: {}", detections.len());
    let result = nms(detections, iou_threshold);
    log::info!("[ORT/YOLOv8] post-NMS: {}", result.len());
    Ok(result)
}

/// Determina layout de features para YOLOv8 según task
/// Retorna (num_classes, extra_start_offset, extra_count)
fn resolve_v8_layout(
    det_len: usize,
    num_classes_config: usize,
    task: &str,
) -> Result<(usize, usize, usize), String> {
    // Mínimo de slots no-clase según task
    let min_non_class: usize = match task {
        "obb" => 5,      // 4 bbox + 1 angle
        "segment" => 36, // 4 bbox + 32 mask
        "pose" => 4,     // 4 bbox (extra = K*3 además de clases)
        _ => 4,          // detect/classify: 4 bbox
    };

    if num_classes_config > 0 {
        if 4 + num_classes_config <= det_len {
            let extra = det_len.saturating_sub(4 + num_classes_config);
            return Ok((num_classes_config, 4 + num_classes_config, extra));
        }
        log::warn!(
            "[ORT/YOLOv8] num_classes_config={} no cabe en features={} (task={}). \
             Ignorando config, infiriendo desde shape.",
            num_classes_config,
            det_len,
            task
        );
    }

    if det_len <= min_non_class {
        return Err(format!(
            "YOLOv8 task={}: features={} insuficiente (mínimo {}+1)",
            task, det_len, min_non_class
        ));
    }

    // Inferir num_classes desde shape y task
    match task {
        "detect" | "classify" => {
            let nc = det_len - 4;
            Ok((nc, 4 + nc, 0))
        }
        "obb" => {
            // features = 4 + C + 1(angle)
            if det_len < 6 {
                return Err(format!("OBB: features={} < 6 mínimo (4+C+1)", det_len));
            }
            let nc = det_len - 5;
            Ok((nc, 4 + nc, 1))
        }
        "segment" => {
            // features = 4 + C + 32(mask_coeffs)
            if det_len < 37 {
                return Err(format!(
                    "Segment: features={} < 37 mínimo (4+C+32)",
                    det_len
                ));
            }
            let nc = det_len - 36;
            Ok((nc, 4 + nc, 32))
        }
        "pose" => {
            // features = 4 + C + K*3, default C=1 (person)
            let nc = 1;
            let extra = det_len - 4 - nc;
            if !extra.is_multiple_of(3) {
                return Err(format!(
                    "Pose: features={} no es compatible con 4+1+K*3 (sobrante={}). \
                     Proporciona el número de clases en la configuración.",
                    det_len,
                    extra % 3
                ));
            }
            Ok((nc, 5, extra))
        }
        _ => {
            let nc = det_len - 4;
            Ok((nc, 4 + nc, 0))
        }
    }
}

// ─── YOLOv5 Parser ──────────────────────────────────────────────────────────

fn parse_yolov5(
    data: &[f32],
    dims: &[usize],
    conf_threshold: f64,
    iou_threshold: f64,
    input_size: u32,
) -> Result<Vec<Detection>, String> {
    let (_batch, dim1, dim2) = (dims[0], dims[1], dims[2]);

    let (num_anchors, det_len, transposed) = if dim1 < dim2 && dim1 >= 6 {
        (dim2, dim1, true)
    } else if dim2 >= 6 {
        (dim1, dim2, false)
    } else {
        return Err(format!(
            "YOLOv5: shape [_, {}, {}] necesita >=6 features",
            dim1, dim2
        ));
    };

    let num_classes = det_len - 5; // 4 coords + 1 objectness
    let stride = dim2;
    let isz = input_size as f64;

    log::info!(
        "[ORT/YOLOv5] transposed={}, anchors={}, features={}, classes={}",
        transposed,
        num_anchors,
        det_len,
        num_classes
    );

    let needs_sigmoid = sample_needs_sigmoid(data, num_anchors, 4, 1, stride, transposed);
    if needs_sigmoid {
        log::info!("[ORT/YOLOv5] Scores son logits, aplicando sigmoid");
    }

    let mut detections = Vec::new();

    for i in 0..num_anchors {
        let val = |col: usize| -> f32 {
            if transposed {
                data[col * stride + i]
            } else {
                data[i * stride + col]
            }
        };

        let mut obj_score = val(4) as f64;
        if needs_sigmoid {
            obj_score = sigmoid(obj_score);
        }
        if obj_score < conf_threshold {
            continue;
        }

        let (best_cls, mut best_cls_score) =
            find_best_class(data, i, 5, num_classes, stride, transposed);
        if needs_sigmoid {
            best_cls_score = sigmoid(best_cls_score);
        }

        let final_score = obj_score * best_cls_score;
        if final_score < conf_threshold {
            continue;
        }

        let cx = val(0) as f64;
        let cy = val(1) as f64;
        let w = val(2) as f64;
        let h = val(3) as f64;

        detections.push(Detection {
            class_id: best_cls,
            confidence: final_score,
            x: (cx - w / 2.0) / isz,
            y: (cy - h / 2.0) / isz,
            width: w / isz,
            height: h / isz,
            angle: None,
            keypoints: None,
            polygon: None,
        });
    }

    log::info!("[ORT/YOLOv5] pre-NMS: {}", detections.len());
    let result = nms(detections, iou_threshold);
    log::info!("[ORT/YOLOv5] post-NMS: {}", result.len());
    Ok(result)
}

// ─── YOLOv10 Parser (end-to-end) ───────────────────────────────────────────

fn parse_yolov10(
    data: &[f32],
    dims: &[usize],
    conf_threshold: f64,
    input_size: u32,
) -> Result<Vec<Detection>, String> {
    let max_det = dims[1];
    let cols = dims[2];

    if cols != 6 {
        return Err(format!("YOLOv10: esperado 6 columnas, obtenido {}", cols));
    }

    let isz = input_size as f64;
    let mut detections = Vec::new();

    for i in 0..max_det {
        let base = i * 6;
        let x1 = data[base] as f64;
        let y1 = data[base + 1] as f64;
        let x2 = data[base + 2] as f64;
        let y2 = data[base + 3] as f64;
        let conf = data[base + 4] as f64;
        let cls_id = data[base + 5] as usize;

        if !conf.is_finite() || conf < conf_threshold {
            continue;
        }

        let w = (x2 - x1).max(0.0);
        let h = (y2 - y1).max(0.0);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }

        detections.push(Detection {
            class_id: cls_id,
            confidence: conf,
            x: x1 / isz,
            y: y1 / isz,
            width: w / isz,
            height: h / isz,
            angle: None,
            keypoints: None,
            polygon: None,
        });
    }

    log::info!("[ORT/YOLOv10] {} detecciones (sin NMS)", detections.len());
    Ok(detections)
}

// ─── Classification Parser ──────────────────────────────────────────────────

fn parse_classification(
    data: &[f32],
    dims: &[usize],
    conf_threshold: f64,
) -> Result<Vec<Classification>, String> {
    let num_classes = match dims.len() {
        2 => dims[1],
        3 if dims[1] == 1 => dims[2],
        3 => dims[2],
        _ => return Err(format!("Clasificación: shape inesperada {:?}", dims)),
    };

    let needs_softmax = data
        .iter()
        .take(num_classes)
        .any(|&v| !(0.0..=1.05).contains(&v));

    let scores: Vec<f64> = if needs_softmax {
        log::info!("[ORT/Cls] Aplicando softmax a {} clases", num_classes);
        let max_val = data
            .iter()
            .take(num_classes)
            .cloned()
            .fold(f32::NEG_INFINITY, f32::max);
        let exp_sum: f64 = data
            .iter()
            .take(num_classes)
            .map(|&v| ((v - max_val) as f64).exp())
            .sum();
        data.iter()
            .take(num_classes)
            .map(|&v| ((v - max_val) as f64).exp() / exp_sum)
            .collect()
    } else {
        data.iter().take(num_classes).map(|&v| v as f64).collect()
    };

    let mut results: Vec<Classification> = scores
        .iter()
        .enumerate()
        .filter(|(_, &s)| s.is_finite() && s >= conf_threshold)
        .map(|(i, &s)| Classification {
            class_id: i,
            confidence: s,
        })
        .collect();

    results.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));

    log::info!(
        "[ORT/Cls] {} clases sobre threshold (top: id={} conf={:.3})",
        results.len(),
        results.first().map(|c| c.class_id).unwrap_or(0),
        results.first().map(|c| c.confidence).unwrap_or(0.0),
    );

    Ok(results)
}

// ─── Multi-Output Parser (SSD, EfficientDet, Faster R-CNN, etc.) ────────────

/// Parsea modelos con múltiples tensores de salida separados.
///
/// Patrones soportados:
/// - TF Object Detection API: boxes[1,N,4] + scores[1,N] + classes[1,N] (+num_det[1])
/// - ONNX Model Zoo: boxes[1,N,4] + scores[1,N,C]
/// - PyTorch-style: boxes[N,4] + labels[N] + scores[N]
///
/// Coordenadas pueden ser normalizadas (0..1) o absolutas (en píxeles).
fn parse_multi_output(
    all_outputs: &[(String, Vec<usize>, Vec<f32>)],
    conf_threshold: f64,
    iou_threshold: f64,
    input_size: u32,
) -> Result<Vec<Detection>, String> {
    // Estrategia: identificar tensores por nombre y/o shape
    let mut boxes_data: Option<(&[f32], &[usize])> = None;
    let mut scores_data: Option<(&[f32], &[usize])> = None;
    let mut labels_data: Option<(&[f32], &[usize])> = None;
    let mut num_det_data: Option<&[f32]> = None;

    for (name, dims, data) in all_outputs {
        let name_lower = name.to_lowercase();

        // Boxes: tiene 4 en última dimensión
        if ((name_lower.contains("box") || name_lower.contains("bbox"))
            || (boxes_data.is_none() && dims.last() == Some(&4)))
            && boxes_data.is_none()
        {
            boxes_data = Some((data, dims));
            continue;
        }

        // Scores: contiene "score" o "conf" en el nombre
        if name_lower.contains("score") || name_lower.contains("conf") {
            scores_data = Some((data, dims));
            continue;
        }

        // Labels/classes
        if name_lower.contains("label") || name_lower.contains("class") {
            labels_data = Some((data, dims));
            continue;
        }

        // Num detections
        if name_lower.contains("num") || (dims.len() == 1 && dims[0] == 1) {
            num_det_data = Some(data);
            continue;
        }
    }

    // Fallback: asignar por shape si los nombres no matchearon
    if boxes_data.is_none() || scores_data.is_none() {
        let mut assigned = vec![false; all_outputs.len()];

        // Boxes: buscar tensor con última dim = 4
        for (i, (_, dims, data)) in all_outputs.iter().enumerate() {
            if !assigned[i] && dims.last() == Some(&4) && boxes_data.is_none() {
                boxes_data = Some((data, dims));
                assigned[i] = true;
                break;
            }
        }

        // Scores: buscar tensor 2D o 3D que no sea boxes
        for (i, (_, dims, data)) in all_outputs.iter().enumerate() {
            if !assigned[i] && dims.last() != Some(&4) && (dims.len() == 2 || dims.len() == 3) {
                if scores_data.is_none() {
                    scores_data = Some((data, dims));
                    assigned[i] = true;
                } else if labels_data.is_none() && dims.len() <= 2 {
                    labels_data = Some((data, dims));
                    assigned[i] = true;
                }
            }
        }

        // Labels: buscar tensor 1D/2D restante
        for (i, (_, dims, data)) in all_outputs.iter().enumerate() {
            if !assigned[i] && labels_data.is_none() && dims.len() <= 2 {
                labels_data = Some((data, dims));
                assigned[i] = true;
            }
        }
    }

    let (box_data, box_dims) =
        boxes_data.ok_or("MultiOutput: no se encontró tensor de boxes (dim con último eje = 4)")?;

    let (score_data, score_dims) =
        scores_data.ok_or("MultiOutput: no se encontró tensor de scores")?;

    // Determinar número de detecciones
    let num_detections = if let Some(nd) = num_det_data {
        (nd[0] as usize).min(get_num_elements(box_dims) / 4)
    } else {
        get_num_elements(box_dims) / 4
    };

    // Determinar si scores son per-class [N, C] o per-detection [N]
    let scores_per_class =
        score_dims.last().map(|&d| d > 1).unwrap_or(false) && score_dims.len() >= 2;

    let isz = input_size as f64;
    let mut detections = Vec::new();

    log::info!(
        "[ORT/MultiOutput] boxes={:?}, scores={:?}, labels={}, num_det={}, per_class={}",
        box_dims,
        score_dims,
        labels_data.is_some(),
        num_detections,
        scores_per_class
    );

    for i in 0..num_detections {
        let (class_id, confidence);

        if scores_per_class {
            // Scores shape [N, C] o [1, N, C]: encontrar mejor clase
            let num_classes = *score_dims.last().unwrap();
            let offset = i * num_classes;
            let mut best_cls = 0;
            let mut best_score = f64::NEG_INFINITY;
            for c in 0..num_classes {
                let s = score_data.get(offset + c).copied().unwrap_or(0.0) as f64;
                if s > best_score {
                    best_score = s;
                    best_cls = c;
                }
            }
            class_id = best_cls;
            confidence = best_score;
        } else {
            // Scores shape [N] o [1, N]: una confianza por detección
            confidence = score_data.get(i).copied().unwrap_or(0.0) as f64;
            class_id = labels_data
                .and_then(|(data, _)| data.get(i))
                .map(|&v| v as usize)
                .unwrap_or(0);
        }

        if confidence < conf_threshold {
            continue;
        }

        // Extraer coordenadas (4 valores por detección)
        let base = i * 4;
        let c0 = box_data.get(base).copied().unwrap_or(0.0) as f64;
        let c1 = box_data.get(base + 1).copied().unwrap_or(0.0) as f64;
        let c2 = box_data.get(base + 2).copied().unwrap_or(0.0) as f64;
        let c3 = box_data.get(base + 3).copied().unwrap_or(0.0) as f64;

        // Detectar formato de coordenadas:
        // - Si todos los valores <= 1.0: normalizadas (TF style, formato y1,x1,y2,x2)
        // - Si valores > 1.0: absolutas en píxeles (formato x1,y1,x2,y2)
        let (x, y, w, h) = if c0 <= 1.0 && c1 <= 1.0 && c2 <= 1.0 && c3 <= 1.0 {
            // Coordenadas normalizadas: TF Object Detection API usa [y1, x1, y2, x2]
            let (y1, x1, y2, x2) = (c0, c1, c2, c3);
            (x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0))
        } else {
            // Coordenadas absolutas: [x1, y1, x2, y2] en píxeles
            let (x1, y1, x2, y2) = (c0, c1, c2, c3);
            (
                x1 / isz,
                y1 / isz,
                ((x2 - x1) / isz).max(0.0),
                ((y2 - y1) / isz).max(0.0),
            )
        };

        if w <= 0.0 || h <= 0.0 {
            continue;
        }

        detections.push(Detection {
            class_id,
            confidence,
            x,
            y,
            width: w,
            height: h,
            angle: None,
            keypoints: None,
            polygon: None,
        });
    }

    log::info!("[ORT/MultiOutput] pre-NMS: {}", detections.len());
    let result = nms(detections, iou_threshold);
    log::info!("[ORT/MultiOutput] post-NMS: {}", result.len());
    Ok(result)
}

/// Cuenta elementos totales de un tensor
fn get_num_elements(dims: &[usize]) -> usize {
    dims.iter().product::<usize>().max(1)
}

// ─── Segmentation Mask → Polygon ────────────────────────────────────────────

/// Computa polígono desde mask coefficients + prototypes
/// Bbox de una detección en coordenadas del tensor de entrada (centro + tamaño).
#[derive(Debug, Clone, Copy)]
struct MaskBox {
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
}

fn compute_mask_polygon(
    coeffs: &[f32],
    proto: &(Vec<usize>, Vec<f32>),
    bbox: MaskBox,
    input_size: f64,
) -> Option<Vec<(f64, f64)>> {
    let (proto_dims, proto_data) = proto;
    let MaskBox {
        cx,
        cy,
        w: bw,
        h: bh,
    } = bbox;
    // proto_dims: [1, 32, mask_h, mask_w]
    if proto_dims.len() != 4 || proto_dims[1] != 32 {
        return None;
    }
    let (mask_h, mask_w) = (proto_dims[2], proto_dims[3]);
    let mask_channels = 32;

    // Bbox en coordenadas del mask
    let scale_x = mask_w as f64 / input_size;
    let scale_y = mask_h as f64 / input_size;
    let x1 = ((cx - bw / 2.0) * scale_x).max(0.0) as usize;
    let y1 = ((cy - bh / 2.0) * scale_y).max(0.0) as usize;
    let x2 = ((cx + bw / 2.0) * scale_x).min(mask_w as f64) as usize;
    let y2 = ((cy + bh / 2.0) * scale_y).min(mask_h as f64) as usize;

    let crop_w = x2.saturating_sub(x1);
    let crop_h = y2.saturating_sub(y1);
    if crop_w < 2 || crop_h < 2 {
        return None;
    }

    // Compute mask: para cada pixel en el crop, mask = sigmoid(sum(coeff[k] * proto[k][y][x]))
    let mut binary_mask = vec![false; crop_h * crop_w];
    for dy in 0..crop_h {
        let py = y1 + dy;
        for dx in 0..crop_w {
            let px = x1 + dx;
            let mut sum = 0.0f32;
            for k in 0..mask_channels {
                // proto layout: [1, 32, H, W] → offset = k*H*W + py*W + px
                sum += coeffs[k] * proto_data[k * mask_h * mask_w + py * mask_w + px];
            }
            let prob = 1.0 / (1.0 + (-sum as f64).exp());
            binary_mask[dy * crop_w + dx] = prob > 0.5;
        }
    }

    // Trazar contorno
    let contour = trace_contour(&binary_mask, crop_w, crop_h);
    if contour.len() < 3 {
        return None;
    }

    // Convertir a coordenadas normalizadas (0..1 respecto a la imagen original)
    let points: Vec<(f64, f64)> = contour
        .iter()
        .map(|&(px, py)| {
            let abs_x = (x1 + px) as f64 / scale_x;
            let abs_y = (y1 + py) as f64 / scale_y;
            (abs_x / input_size, abs_y / input_size)
        })
        .collect();

    // Simplificar polígono (epsilon relativo al tamaño del bbox)
    let epsilon = 0.002; // ~0.2% de la imagen
    let simplified = simplify_polygon(&points, epsilon);

    if simplified.len() >= 3 {
        Some(simplified)
    } else {
        Some(points)
    }
}

/// Moore boundary tracing para extraer contorno de una máscara binaria
fn trace_contour(mask: &[bool], width: usize, height: usize) -> Vec<(usize, usize)> {
    // Encontrar primer pixel no-zero (scan izq→der, arriba→abajo)
    let mut start = None;
    for y in 0..height {
        for x in 0..width {
            if mask[y * width + x] {
                start = Some((x, y));
                break;
            }
        }
        if start.is_some() {
            break;
        }
    }

    let (sx, sy) = match start {
        Some(s) => s,
        None => return vec![],
    };

    // 8 direcciones: 0=E, 1=SE, 2=S, 3=SW, 4=W, 5=NW, 6=N, 7=NE
    const DIRS: [(i32, i32); 8] = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ];

    let is_set = |x: i32, y: i32| -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < width
            && (y as usize) < height
            && mask[y as usize * width + x as usize]
    };

    let mut contour = vec![(sx, sy)];
    let mut cx = sx as i32;
    let mut cy = sy as i32;
    let mut dir: usize = 6; // empezar buscando desde arriba (vinimos del oeste)
    let max_iter = width * height * 2;

    for _ in 0..max_iter {
        let start_dir = (dir + 5) % 8; // retroceder 3 posiciones
        let mut found = false;

        for step in 0..8 {
            let d = (start_dir + step) % 8;
            let nx = cx + DIRS[d].0;
            let ny = cy + DIRS[d].1;

            if is_set(nx, ny) {
                cx = nx;
                cy = ny;
                dir = d;

                if cx == sx as i32 && cy == sy as i32 {
                    return contour;
                }
                contour.push((cx as usize, cy as usize));
                found = true;
                break;
            }
        }

        if !found {
            break;
        }
    }

    contour
}

/// Simplificación Douglas-Peucker
fn simplify_polygon(points: &[(f64, f64)], epsilon: f64) -> Vec<(f64, f64)> {
    if points.len() <= 2 {
        return points.to_vec();
    }

    let first = points[0];
    let last = *points.last().unwrap();

    let mut max_dist = 0.0;
    let mut max_idx = 0;

    for (i, p) in points.iter().enumerate().skip(1).take(points.len() - 2) {
        let d = point_line_distance(*p, first, last);
        if d > max_dist {
            max_dist = d;
            max_idx = i;
        }
    }

    if max_dist > epsilon {
        let left = simplify_polygon(&points[..=max_idx], epsilon);
        let right = simplify_polygon(&points[max_idx..], epsilon);
        let mut result = left;
        result.pop(); // evitar duplicar punto del medio
        result.extend_from_slice(&right);
        result
    } else {
        vec![first, last]
    }
}

fn point_line_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-12 {
        return ((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt();
    }
    ((dy * p.0 - dx * p.1 + b.0 * a.1 - b.1 * a.0).abs()) / len_sq.sqrt()
}

// ─── Common Utilities ───────────────────────────────────────────────────────

fn find_best_class(
    data: &[f32],
    det_idx: usize,
    class_offset: usize,
    num_classes: usize,
    stride: usize,
    transposed: bool,
) -> (usize, f64) {
    let mut best_cls = 0;
    let mut best_score = f64::NEG_INFINITY;
    for c in 0..num_classes {
        let col = class_offset + c;
        let idx = if transposed {
            col * stride + det_idx
        } else {
            det_idx * stride + col
        };
        if idx >= data.len() {
            break;
        }
        let v = data[idx] as f64;
        if v > best_score {
            best_score = v;
            best_cls = c;
        }
    }
    (best_cls, best_score)
}

fn sample_needs_sigmoid(
    data: &[f32],
    num_det: usize,
    offset: usize,
    count: usize,
    stride: usize,
    transposed: bool,
) -> bool {
    let n = num_det.min(100);
    for i in 0..n {
        for c in 0..count {
            let col = offset + c;
            let idx = if transposed {
                col * stride + i
            } else {
                i * stride + col
            };
            if idx >= data.len() {
                return false;
            }
            let v = data[idx];
            if !(0.0..=1.0).contains(&v) {
                return true;
            }
        }
    }
    false
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

fn nms(mut detections: Vec<Detection>, iou_threshold: f64) -> Vec<Detection> {
    // Un NaN pasa el filtro de umbral (`NaN < t` es falso): se descarta aquí.
    detections.retain(|d| d.confidence.is_finite());
    detections.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut keep = Vec::new();
    for det in &detections {
        let dominated = keep.iter().any(|kept: &Detection| {
            kept.class_id == det.class_id && compute_iou(det, kept) > iou_threshold
        });
        if !dominated {
            keep.push(det.clone());
        }
    }
    keep
}

fn compute_iou(a: &Detection, b: &Detection) -> f64 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.width).min(b.x + b.width);
    let y2 = (a.y + a.height).min(b.y + b.height);
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let area_a = a.width * a.height;
    let area_b = b.width * b.height;
    let union = area_a + area_b - inter;
    if union > 0.0 {
        inter / union
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caja(x: f64, y: f64, w: f64, h: f64) -> Detection {
        Detection {
            class_id: 0,
            confidence: 0.9,
            x,
            y,
            width: w,
            height: h,
            angle: None,
            keypoints: None,
            polygon: None,
        }
    }

    #[test]
    fn letterbox_como_ultralytics() {
        // 1280x720 → 640: escala 0.5, 640x360, relleno vertical 140.
        let enc = calcular_encuadre(1280, 720, 640, false);
        assert_eq!(enc.scale, 0.5);
        assert_eq!((enc.pad_x, enc.pad_y), (0.0, 140.0));
        // Cuadrada: sin relleno.
        let enc = calcular_encuadre(800, 800, 640, false);
        assert_eq!((enc.pad_x, enc.pad_y), (0.0, 0.0));
    }

    #[test]
    fn lienzo_con_relleno_gris() {
        let img = image::RgbImage::from_pixel(200, 100, image::Rgb([10, 20, 30]));
        let enc = calcular_encuadre(200, 100, 64, false);
        let lienzo = encuadrar_rgb8(img, &enc).unwrap();
        assert_eq!(lienzo.len(), 64 * 64 * 3);
        // Primera fila: relleno. Centro: imagen.
        assert_eq!(&lienzo[0..3], &[GRIS_LETTERBOX; 3]);
        let centro = (32 * 64 + 32) * 3;
        assert_eq!(&lienzo[centro..centro + 3], &[10, 20, 30]);
    }

    #[test]
    fn deshacer_devuelve_coordenadas_de_la_imagen() {
        let enc = calcular_encuadre(1280, 720, 640, false);
        // Caja en el tensor: (160,240)-(480,400) px → imagen (320,200)-(960,520).
        let det = caja(160.0 / 640.0, 240.0 / 640.0, 320.0 / 640.0, 160.0 / 640.0);
        let out = deshacer_encuadre(vec![det], &enc);
        let d = &out[0];
        assert!((d.x - 320.0 / 1280.0).abs() < 1e-9);
        assert!((d.y - 200.0 / 720.0).abs() < 1e-9);
        assert!((d.width - 640.0 / 1280.0).abs() < 1e-9);
        assert!((d.height - 320.0 / 720.0).abs() < 1e-9);
    }

    #[test]
    fn caja_al_borde_se_recorta_por_extremo() {
        let enc = calcular_encuadre(640, 640, 640, false);
        // Sale por la izquierda: x1=-0.1, x2=0.3 → [0, 0.3].
        let out = deshacer_encuadre(vec![caja(-0.1, 0.2, 0.4, 0.2)], &enc);
        assert!((out[0].x - 0.0).abs() < 1e-9);
        assert!((out[0].width - 0.3).abs() < 1e-9);
        // Sale por la derecha: x1=0.8, x2=1.2 → [0.8, 1.0].
        let out = deshacer_encuadre(vec![caja(0.8, 0.2, 0.4, 0.2)], &enc);
        assert!((out[0].x + out[0].width - 1.0).abs() < 1e-9);
    }

    #[test]
    fn caja_en_el_relleno_se_descarta() {
        let enc = calcular_encuadre(1280, 720, 640, false);
        // Toda dentro de la franja superior de relleno (y < 140 px).
        let out = deshacer_encuadre(vec![caja(0.2, 0.0, 0.2, 100.0 / 640.0)], &enc);
        assert!(out.is_empty());
    }

    #[test]
    fn nombres_de_python_con_apostrofo() {
        let n = parse_names_metadata(r#"{0: 'sano', 1: "Crohn's", 2: 'a\'b'}"#).unwrap();
        assert_eq!(n, vec!["sano", "Crohn's", "a'b"]);
        let n = parse_names_metadata("['x', 'y']").unwrap();
        assert_eq!(n, vec!["x", "y"]);
        let n = parse_names_metadata(r#"{"0": "a", "1": "b"}"#).unwrap();
        assert_eq!(n, vec!["a", "b"]);
        assert!(parse_names_metadata("{0: 'a'").is_none());
    }

    #[test]
    fn nms_ignora_nan() {
        let mut a = caja(0.1, 0.1, 0.2, 0.2);
        a.confidence = f64::NAN;
        let b = caja(0.5, 0.5, 0.2, 0.2);
        let out = nms(vec![a, b], 0.45);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].confidence, 0.9);
    }
}
