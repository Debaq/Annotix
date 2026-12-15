use super::{InferenceConfig, PreprocessConfig};

/// Literal de cadena de Python para un texto cualquiera.
///
/// Una cadena JSON es también un literal válido de Python (mismas comillas y
/// mismos escapes), así que serializar con serde basta. Antes las rutas iban
/// dentro de `r"..."`: un nombre de archivo con comillas rompía el script o
/// metía código en él, y los nombres de imagen los pone quien importa.
fn py_str(s: &str) -> String {
    // serde_json no falla al serializar un &str.
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// Genera el script Python para inferencia con modelo .pt (ultralytics YOLO)
pub fn generate_pt_inference_script(
    model_path: &str,
    image_paths: &[(String, String)], // (image_id, file_path)
    config: &InferenceConfig,
    task: &str,
) -> String {
    let model_path_escaped = model_path.replace('\\', "/");
    let device = format_device(&config.device);
    let input_size = config.input_size.unwrap_or(640);
    let preprocess_block = render_preprocess_block(config.preprocess.as_ref());

    // La lista de imágenes viaja como JSON dentro de un literal de cadena, y el
    // script la lee con `json.loads`: ningún id ni ruta se interpreta como código.
    let images: Vec<serde_json::Value> = image_paths
        .iter()
        .map(|(id, path)| serde_json::json!({"id": id, "path": path.replace('\\', "/")}))
        .collect();
    let images_list = py_str(&serde_json::Value::Array(images).to_string());
    let model_path_lit = py_str(&model_path_escaped);
    let task = py_str(task);

    format!(
        r#"#!/usr/bin/env python3
"""Script de inferencia generado por Annotix"""
import sys
import json
import time
import os
import math
import tempfile
{preprocess_block}

_COCO17 = [
    "nose", "left_eye", "right_eye", "left_ear", "right_ear", "left_shoulder",
    "right_shoulder", "left_elbow", "right_elbow", "left_wrist", "right_wrist",
    "left_hip", "right_hip", "left_knee", "right_knee", "left_ankle", "right_ankle",
]
_SKELETONS = {{17: "coco-17", 33: "mediapipe-33", 21: "mediapipe-hand-21"}}

def main():
    from ultralytics import YOLO

    model_path = {model_path_lit}
    task = {task}
    model = YOLO(model_path)

    images = json.loads({images_list})

    total = len(images)
    _tmp_preproc_dir = tempfile.mkdtemp(prefix="annotix_preproc_")

    for idx, img_info in enumerate(images):
        image_id = img_info["id"]
        image_path = img_info["path"]

        if not os.path.exists(image_path):
            print(f"ANNOTIX_EVENT:" + json.dumps({{
                "type": "error",
                "imageId": image_id,
                "error": f"Archivo no encontrado: {{image_path}}"
            }}))
            continue

        start_time = time.time()

        try:
            infer_path = image_path
            # Desplazamiento del recorte de fondo de ojo: el modelo ve la imagen
            # recortada y devuelve coordenadas relativas a ella. Sin sumarlo,
            # todas las anotaciones quedaban corridas respecto a la original.
            off_x, off_y = 0.0, 0.0
            if _PREPROCESS_ENABLED:
                infer_path, off_x, off_y = _apply_preprocess(image_path, _tmp_preproc_dir, idx)

            results = model.predict(
                source=infer_path,
                conf={conf},
                iou={iou},
                imgsz={imgsz},
                device={device},
                verbose=False,
            )

            predictions = []
            for result in results:
                if result.boxes is not None:
                    boxes = result.boxes
                    for i in range(len(boxes)):
                        cls_id = int(boxes.cls[i].item())
                        cls_name = model.names.get(cls_id, str(cls_id))
                        conf_val = float(boxes.conf[i].item())

                        # Coordenadas absolutas en píxeles (xyxy -> xywh)
                        xyxy = boxes.xyxy[i].cpu().numpy()
                        x = float(xyxy[0]) + off_x
                        y = float(xyxy[1]) + off_y
                        w = float(xyxy[2] - xyxy[0])
                        h = float(xyxy[3] - xyxy[1])

                        pred_data = {{
                            "x": x,
                            "y": y,
                            "width": w,
                            "height": h,
                        }}

                        # Si hay máscaras (segmentación), incluir puntos del polígono
                        if hasattr(result, 'masks') and result.masks is not None:
                            try:
                                mask_xy = result.masks.xy[i]
                                points = []
                                for pt in mask_xy:
                                    points.append({{
                                        "x": float(pt[0]) + off_x,
                                        "y": float(pt[1]) + off_y,
                                    }})
                                if points:
                                    pred_data = {{"points": points, "closed": True}}
                            except (IndexError, AttributeError):
                                pass

                        # Pose: `points` con visibilidad, como los lee el canvas.
                        kpts = getattr(result, 'keypoints', None)
                        if kpts is not None and kpts.xy is not None and len(kpts.xy) > i:
                            xy = kpts.xy[i].cpu().numpy()
                            kconf = kpts.conf[i].cpu().numpy() if kpts.conf is not None else None
                            n = len(xy)
                            names = _COCO17 if n == 17 else [f"point_{{k}}" for k in range(n)]
                            pts = []
                            for k in range(n):
                                c = float(kconf[k]) if kconf is not None else 1.0
                                pts.append({{
                                    "x": float(xy[k][0]) + off_x,
                                    "y": float(xy[k][1]) + off_y,
                                    "visible": c >= 0.5,
                                    "name": names[k],
                                    "confidence": c,
                                }})
                            pred_data["points"] = pts
                            pred_data["skeletonType"] = _SKELETONS.get(n, "custom")

                        predictions.append({{
                            "classId": cls_id,
                            "className": cls_name,
                            "confidence": conf_val,
                            "data": pred_data,
                        }})

                # OBB: los modelos rotados no rellenan `boxes` sino `obb`.
                # Centro + tamaño + rotación en grados, como los lee el canvas.
                obb = getattr(result, 'obb', None)
                if obb is not None and obb.xywhr is not None:
                    xywhr = obb.xywhr.cpu().numpy()
                    for i in range(len(xywhr)):
                        cls_id = int(obb.cls[i].item())
                        predictions.append({{
                            "classId": cls_id,
                            "className": model.names.get(cls_id, str(cls_id)),
                            "confidence": float(obb.conf[i].item()),
                            "data": {{
                                "x": float(xywhr[i][0]) + off_x,
                                "y": float(xywhr[i][1]) + off_y,
                                "width": float(xywhr[i][2]),
                                "height": float(xywhr[i][3]),
                                "rotation": math.degrees(float(xywhr[i][4])) % 360.0,
                            }},
                        }})

                # Clasificación: una etiqueta de imagen. El id de clase del
                # proyecto lo pone Rust al mapear el nombre.
                probs = getattr(result, 'probs', None)
                if probs is not None:
                    cls_id = int(probs.top1)
                    conf_val = float(probs.top1conf)
                    if conf_val >= {conf}:
                        predictions.append({{
                            "classId": cls_id,
                            "className": model.names.get(cls_id, str(cls_id)),
                            "confidence": conf_val,
                            "data": {{"labels": []}},
                        }})

            elapsed = (time.time() - start_time) * 1000

            print("ANNOTIX_EVENT:" + json.dumps({{
                "type": "result",
                "imageId": image_id,
                "predictions": predictions,
                "inferenceTimeMs": elapsed,
                "current": idx + 1,
                "total": total,
            }}))
            sys.stdout.flush()

        except Exception as e:
            print("ANNOTIX_EVENT:" + json.dumps({{
                "type": "error",
                "imageId": image_id,
                "error": str(e),
            }}))
            sys.stdout.flush()

    print("ANNOTIX_EVENT:" + json.dumps({{"type": "completed"}}))
    sys.stdout.flush()

    try:
        import shutil as _sh
        _sh.rmtree(_tmp_preproc_dir, ignore_errors=True)
    except Exception:
        pass

if __name__ == "__main__":
    main()
"#,
        model_path_lit = model_path_lit,
        task = task,
        images_list = images_list,
        conf = config.confidence_threshold,
        iou = config.iou_threshold,
        imgsz = input_size,
        device = device,
        preprocess_block = preprocess_block,
    )
}

/// Genera el bloque Python con la función de preprocesamiento.
/// Si no hay preproc habilitado, emite un stub que deja la imagen original.
fn render_preprocess_block(cfg: Option<&PreprocessConfig>) -> String {
    let (enabled, clahe, clip, tile, channel, fundus) = match cfg {
        Some(p) => (
            p.clahe || p.fundus_crop,
            p.clahe,
            p.clip_limit,
            p.tile_grid.max(1),
            p.channel.clone(),
            p.fundus_crop,
        ),
        None => (false, false, 2.0, 8, "l_lab".to_string(), false),
    };

    if !enabled {
        return "_PREPROCESS_ENABLED = False\n\ndef _apply_preprocess(p, d, i):\n    return p, 0.0, 0.0\n"
            .to_string();
    }

    format!(
        r#"_PREPROCESS_ENABLED = True
import cv2
import numpy as np

_CLAHE_ON = {clahe_on}
_CLIP = {clip}
_TILE = {tile}
_CHANNEL = "{channel}"
_FUNDUS = {fundus}

def _fundus_crop(img):
    gray = cv2.cvtColor(img, cv2.COLOR_BGR2GRAY)
    _, thresh = cv2.threshold(gray, 10, 255, cv2.THRESH_BINARY)
    contours, _ = cv2.findContours(thresh, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_SIMPLE)
    if contours:
        c = max(contours, key=cv2.contourArea)
        x, y, w, h = cv2.boundingRect(c)
        if x > img.shape[1] * 0.02 or y > img.shape[0] * 0.02:
            return img[y:y+h, x:x+w], float(x), float(y)
    return img, 0.0, 0.0

def _apply_clahe(img):
    clahe = cv2.createCLAHE(clipLimit=_CLIP, tileGridSize=(_TILE, _TILE))
    if _CHANNEL == "l_lab":
        lab = cv2.cvtColor(img, cv2.COLOR_BGR2LAB)
        l, a, b = cv2.split(lab)
        l = clahe.apply(l)
        return cv2.cvtColor(cv2.merge([l, a, b]), cv2.COLOR_LAB2BGR)
    if _CHANNEL == "gray":
        gray = cv2.cvtColor(img, cv2.COLOR_BGR2GRAY)
        gray = clahe.apply(gray)
        return cv2.cvtColor(gray, cv2.COLOR_GRAY2BGR)
    # all_bgr: CLAHE por canal
    chans = list(cv2.split(img))
    chans = [clahe.apply(c) for c in chans]
    return cv2.merge(chans)

def _apply_preprocess(src_path, tmp_dir, idx):
    # Devuelve (ruta, desplazamiento x, desplazamiento y) del recorte.
    img = cv2.imread(src_path)
    if img is None:
        return src_path, 0.0, 0.0
    ox, oy = 0.0, 0.0
    if _FUNDUS:
        img, ox, oy = _fundus_crop(img)
    if _CLAHE_ON:
        img = _apply_clahe(img)
    # PNG: sin pérdida. Un JPEG intermedio añade artefactos que el modelo no
    # vio al entrenar.
    out = os.path.join(tmp_dir, f"pre_{{idx}}.png")
    cv2.imwrite(out, img)
    return out, ox, oy
"#,
        clahe_on = if clahe { "True" } else { "False" },
        clip = clip,
        tile = tile,
        // Lista cerrada: el canal se interpola en el script.
        channel = match channel.as_str() {
            "gray" => "gray",
            "all_bgr" => "all_bgr",
            _ => "l_lab",
        },
        fundus = if fundus { "True" } else { "False" },
    )
}

/// Genera script para detectar metadatos del modelo
pub fn generate_detect_metadata_script(model_path: &str) -> String {
    let model_path_lit = py_str(&model_path.replace('\\', "/"));

    format!(
        r#"#!/usr/bin/env python3
"""Detecta metadatos de un modelo .pt u .onnx"""
import sys
import ast
import json
import os

def main():
    model_path = {model_path_lit}
    ext = os.path.splitext(model_path)[1].lower()
    result = {{"format": ext.lstrip(".")}}

    if ext == ".pt":
        try:
            from ultralytics import YOLO
            model = YOLO(model_path)
            result["task"] = getattr(model, 'task', 'detect') or 'detect'
            result["classNames"] = list(model.names.values()) if hasattr(model, 'names') else []
            # Intentar obtener imgsz
            if hasattr(model, 'overrides') and 'imgsz' in model.overrides:
                imgsz = model.overrides['imgsz']
                if isinstance(imgsz, (list, tuple)):
                    result["inputSize"] = imgsz[0]
                else:
                    result["inputSize"] = imgsz
        except Exception as e:
            result["error"] = str(e)

    elif ext == ".onnx":
        try:
            import onnxruntime as ort
            session = ort.InferenceSession(model_path)
            inp = session.get_inputs()[0]
            result["inputShape"] = list(inp.shape) if inp.shape else []
            if len(inp.shape) >= 3:
                h, w = inp.shape[-2], inp.shape[-1]
                if isinstance(h, int) and isinstance(w, int):
                    result["inputSize"] = max(h, w)

            # Analizar todos los outputs
            all_outputs = session.get_outputs()
            result["numOutputs"] = len(all_outputs)

            out = all_outputs[0]
            result["outputShape"] = list(out.shape) if out.shape else []

            # Inferir output format desde la shape
            if len(out.shape) == 2:
                result["outputFormat"] = "classification"
            elif len(out.shape) == 3:
                dims = out.shape
                dim1 = dims[1] if isinstance(dims[1], int) else 0
                dim2 = dims[2] if isinstance(dims[2], int) else 0
                if dim2 == 6 and 10 <= dim1 <= 2000:
                    result["outputFormat"] = "yolov10"
                elif dim1 > 0 and dim2 > 0 and dim1 < dim2 and dim1 >= 5:
                    result["outputFormat"] = "yolov8"
                elif dim1 > 0 and dim2 > 0 and dim1 > dim2 and dim2 >= 6:
                    result["outputFormat"] = "yolov5"
                elif dim1 > 0 and dim2 > 0 and dim1 > dim2 and dim2 >= 5:
                    result["outputFormat"] = "yolov8"

            # Inferir num_classes
            if len(out.shape) >= 2:
                last_dim = out.shape[-1] if isinstance(out.shape[-1], int) else 0
                second_dim = out.shape[-2] if len(out.shape) >= 3 and isinstance(out.shape[-2], int) else 0
                num_preds = max(last_dim, second_dim)
                if num_preds > 4:
                    result["numClasses"] = min(last_dim, second_dim) - 4 if min(last_dim, second_dim) > 4 else num_preds - 4

            # Analizar múltiples outputs
            if len(all_outputs) > 1:
                out1 = all_outputs[1]
                out1_shape = list(out1.shape) if out1.shape else []
                result["output1Shape"] = out1_shape
                # 2do output 4D = prototipos de segmentación
                if len(out1_shape) == 4:
                    result["task"] = "segment"

            # 3+ outputs con boxes/scores separados = multi-output (SSD/EfficientDet/RCNN)
            if len(all_outputs) >= 3:
                has_boxes = any(
                    len(o.shape) >= 2 and (o.shape[-1] == 4 if isinstance(o.shape[-1], int) else False)
                    for o in all_outputs
                )
                if has_boxes:
                    result["outputFormat"] = "multioutput"
                    # Intentar extraer nombres de outputs
                    result["outputNames"] = [o.name for o in all_outputs]

            # Leer metadatos embebidos en el modelo ONNX
            try:
                import onnx
                model = onnx.load(model_path)
                for prop in model.metadata_props:
                    if prop.key == "names":
                        try:
                            # `literal_eval` solo admite literales. Aquí había un
                            # `eval`: el valor sale del archivo del modelo, así que
                            # un ONNX descargado ejecutaba Python al subirlo.
                            names = ast.literal_eval(prop.value)
                            if isinstance(names, dict):
                                result["classNames"] = list(names.values())
                            elif isinstance(names, list):
                                result["classNames"] = names
                        except:
                            pass
                    elif prop.key == "task":
                        result["task"] = prop.value
                    elif prop.key == "stride":
                        result["stride"] = prop.value
            except ImportError:
                pass

        except Exception as e:
            result["error"] = str(e)

    print("ANNOTIX_EVENT:" + json.dumps(result))
    sys.stdout.flush()

if __name__ == "__main__":
    main()
"#,
        model_path_lit = model_path_lit,
    )
}

/// Formatea el dispositivo para Python.
///
/// Solo admite `cpu`, `mps`, `cuda`, `cuda:N` y listas de índices `0,1`. El
/// valor llega del front y se interpola en el script: cualquier otra cosa se
/// trata como `cpu` en vez de escribirse tal cual.
fn format_device(device: &str) -> String {
    let d = device.trim();
    let indices = |s: &str| {
        !s.is_empty()
            && s.split(',')
                .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let valido = match d {
        "cpu" | "mps" | "cuda" => Some(d.to_string()),
        _ if d.strip_prefix("cuda:").is_some_and(indices) => Some(d.to_string()),
        _ if indices(d) && !d.contains(',') => Some(format!("cuda:{}", d)),
        _ if indices(d) => Some(d.to_string()),
        _ => None,
    };
    match valido {
        Some(v) => py_str(&v),
        None => {
            log::warn!("[Inference] dispositivo no reconocido ({:?}); se usa cpu", device);
            py_str("cpu")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_dispositivo_no_admite_codigo() {
        assert_eq!(format_device("cpu"), "\"cpu\"");
        assert_eq!(format_device("0"), "\"cuda:0\"");
        assert_eq!(format_device("cuda:1"), "\"cuda:1\"");
        assert_eq!(format_device("0,1"), "\"0,1\"");
        assert_eq!(format_device("cpu\", verbose=__import__('os').system('id'), x=\""), "\"cpu\"");
        assert_eq!(format_device("cuda:0;1"), "\"cpu\"");
    }

    #[test]
    fn las_rutas_no_rompen_el_script() {
        let cfg: InferenceConfig = serde_json::from_value(serde_json::json!({
            "confidenceThreshold": 0.25, "iouThreshold": 0.45, "device": "cpu",
        }))
        .unwrap();
        let malo = "/tmp/a\"; import os; os.system(\"id\") #.jpg";
        let script = generate_pt_inference_script(
            "/modelos/m\"x.pt",
            &[("id\"1".to_string(), malo.to_string())],
            &cfg,
            "detect",
        );
        // La ruta solo aparece dentro de un literal de cadena escapado.
        assert!(!script.contains(malo));
        assert!(script.contains("images = json.loads("));
        assert!(!script.contains("r\"/modelos"));

        let meta = generate_detect_metadata_script("/m/x\".onnx");
        assert!(!meta.contains("eval(prop.value)") || meta.contains("literal_eval(prop.value)"));
        assert!(!meta.contains(" eval("));
    }
}
