use serde_json::json;
use std::collections::HashMap;
use zip::ZipArchive;

use super::yolo::{get_image_dimensions, list_all_files, read_zip_bytes, read_zip_text};
use super::{create_annotation, create_class, ImageImportData, ImportData};
use crate::store::project_file::AnnotationEntry;

pub fn import_data(
    archive: &mut ZipArchive<std::fs::File>,
    _project_type: &str,
) -> Result<ImportData, String> {
    let content = read_zip_text(archive, "annotations.json")?;
    let data: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| format!("Error parseando annotations.json: {}", e))?;

    let categories = data
        .get("categories")
        .and_then(|c| c.as_array())
        .ok_or("Falta 'categories' en el formato COCO")?;

    let coco_images = data
        .get("images")
        .and_then(|i| i.as_array())
        .ok_or("Falta 'images' en el formato COCO")?;

    let annotations_arr = data
        .get("annotations")
        .and_then(|a| a.as_array())
        .ok_or("Falta 'annotations' en el formato COCO")?;

    // Las clases toman el índice de su posición en `categories`, y un mapa lleva
    // del id de COCO a ese índice. Antes se restaba 1 al id a ciegas: con ids
    // que no empiezan en 1 o tienen huecos (los 80 de COCO van del 1 al 90) las
    // clases salían desplazadas o con id -1.
    let mut cat_idx: HashMap<i64, i64> = HashMap::new();
    let mut kpt_names: HashMap<i64, Vec<String>> = HashMap::new();
    let mut classes = Vec::new();
    for cat in categories {
        let Some(id) = cat.get("id").and_then(|i| i.as_i64()) else {
            continue;
        };
        if cat_idx.contains_key(&id) {
            continue;
        }
        let idx = classes.len() as i64;
        let name = cat
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("unknown");
        classes.push(create_class(idx, name, None));
        cat_idx.insert(id, idx);
        if let Some(names) = cat.get("keypoints").and_then(|k| k.as_array()) {
            kpt_names.insert(
                idx,
                names
                    .iter()
                    .filter_map(|n| n.as_str().map(str::to_string))
                    .collect(),
            );
        }
    }

    // Group annotations by image_id
    let mut anns_by_image: HashMap<i64, Vec<&serde_json::Value>> = HashMap::new();
    for ann in annotations_arr {
        if let Some(img_id) = ann.get("image_id").and_then(|i| i.as_i64()) {
            anns_by_image.entry(img_id).or_default().push(ann);
        }
    }

    // Las imágenes pueden estar en `images/`, en la raíz o en una subcarpeta
    // (`train2017/…`): se buscan por la ruta tal cual y, si no, por nombre.
    let archivos = list_all_files(archive);
    let por_nombre: HashMap<String, &String> = archivos
        .iter()
        .map(|f| (f.rsplit('/').next().unwrap_or(f).to_lowercase(), f))
        .collect();

    let mut images = Vec::new();
    let mut sin_archivo = 0usize;
    let mut descartadas = 0usize;
    let mut tipos = Tipos::default();

    for coco_img in coco_images {
        let img_id = coco_img.get("id").and_then(|i| i.as_i64()).unwrap_or(0);
        let file_name = coco_img
            .get("file_name")
            .and_then(|f| f.as_str())
            .unwrap_or("");
        let coco_w = coco_img.get("width").and_then(|w| w.as_u64()).unwrap_or(0) as u32;
        let coco_h = coco_img.get("height").and_then(|h| h.as_u64()).unwrap_or(0) as u32;

        if file_name.is_empty() {
            continue;
        }

        let base = file_name.rsplit('/').next().unwrap_or(file_name);
        let candidatos = [format!("images/{}", file_name), file_name.to_string()];
        let ruta = candidatos
            .iter()
            .find(|c| archivos.iter().any(|a| a.eq_ignore_ascii_case(c)))
            .cloned()
            .or_else(|| por_nombre.get(&base.to_lowercase()).map(|s| s.to_string()));
        let image_data = match ruta.and_then(|r| read_zip_bytes(archive, &r).ok()) {
            Some(d) => d,
            None => {
                sin_archivo += 1;
                continue;
            }
        };

        // El tamaño real manda: es contra el que se recortan las anotaciones.
        let (width, height) = match get_image_dimensions(&image_data) {
            Ok(d) => d,
            Err(_) if coco_w > 0 && coco_h > 0 => (coco_w, coco_h),
            Err(_) => {
                sin_archivo += 1;
                continue;
            }
        };

        let coco_anns = anns_by_image
            .get(&img_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let (annotations, malas) =
            parse_coco_annotations(coco_anns, &cat_idx, &kpt_names, width, height, &mut tipos);
        descartadas += malas;

        images.push(ImageImportData {
            // Solo el nombre: una barra en `name` acaba como ruta al exportar.
            name: base.to_string(),
            data: image_data,
            width,
            height,
            annotations,
        });
    }

    let mut warnings = Vec::new();
    if sin_archivo > 0 {
        warnings.push(format!(
            "{} imágenes del JSON sin archivo legible en el ZIP",
            sin_archivo
        ));
    }
    if descartadas > 0 {
        warnings.push(format!(
            "{} anotaciones descartadas (categoría desconocida, máscara RLE comprimida o geometría vacía)",
            descartadas
        ));
    }

    Ok(ImportData {
        classes,
        images,
        warnings,
        project_type: tipos.project_type().map(str::to_string),
    })
}

/// Cuántas anotaciones de cada tipo se importaron, para elegir el tipo de proyecto.
#[derive(Default)]
struct Tipos {
    bbox: usize,
    polygon: usize,
    keypoints: usize,
    landmarks: usize,
    obb: usize,
    mask: usize,
}

impl Tipos {
    fn project_type(&self) -> Option<&'static str> {
        let t = [
            (self.keypoints, "keypoints"),
            (self.landmarks, "landmarks"),
            (self.obb, "obb"),
            (self.mask, "mask"),
            (self.polygon, "instance-segmentation"),
            (self.bbox, "bbox"),
        ];
        // El tipo más específico presente gana (el orden de la lista).
        t.iter().find(|(n, _)| *n > 0).map(|(_, tipo)| *tipo)
    }
}

/// RLE sin comprimir de COCO (`counts` como lista) → PNG RGBA con alfa, que es
/// como la app guarda las máscaras.
fn rle_a_png(counts: &[u64], w: usize, h: usize) -> Option<String> {
    use base64::Engine;
    if w == 0 || h == 0 || counts.iter().sum::<u64>() != (w * h) as u64 {
        return None;
    }
    let mut img = image::RgbaImage::new(w as u32, h as u32);
    let (mut pos, mut valor) = (0usize, false);
    for &n in counts {
        if valor {
            for i in pos..pos + n as usize {
                // Recorrido por columnas.
                img.put_pixel((i / h) as u32, (i % h) as u32, image::Rgba([255, 255, 255, 255]));
            }
        }
        pos += n as usize;
        valor = !valor;
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
    ))
}

fn skeleton_type(n: usize) -> &'static str {
    match n {
        17 => "coco-17",
        33 => "mediapipe-33",
        21 => "mediapipe-hand-21",
        _ => "custom",
    }
}

/// Devuelve las anotaciones y cuántas se descartaron.
fn parse_coco_annotations(
    coco_anns: &[&serde_json::Value],
    cat_idx: &HashMap<i64, i64>,
    kpt_names: &HashMap<i64, Vec<String>>,
    width: u32,
    height: u32,
    tipos: &mut Tipos,
) -> (Vec<AnnotationEntry>, usize) {
    let mut annotations = Vec::new();
    let mut malas = 0usize;
    let (w, h) = (width as f64, height as f64);
    let num = |v: &serde_json::Value| v.as_f64().filter(|n| n.is_finite());

    for ann in coco_anns {
        let Some(class_id) = ann
            .get("category_id")
            .and_then(|c| c.as_i64())
            .and_then(|c| cat_idx.get(&c).copied())
        else {
            malas += 1;
            continue;
        };

        // Caja `[x, y, w, h]` recortada a la imagen.
        let caja = ann.get("bbox").and_then(|b| b.as_array()).and_then(|b| {
            let v: Option<Vec<f64>> = b.iter().take(4).map(num).collect();
            let v = v.filter(|v| v.len() == 4)?;
            let x1 = v[0].clamp(0.0, w);
            let y1 = v[1].clamp(0.0, h);
            let x2 = (v[0] + v[2]).clamp(0.0, w);
            let y2 = (v[1] + v[3]).clamp(0.0, h);
            (x2 > x1 && y2 > y1).then_some([x1, y1, x2 - x1, y2 - y1])
        });

        // OBB exportado por esta app: se recupera con su rotación.
        if let Some(o) = ann.get("annotix_obb") {
            let campo = |k: &str| o.get(k).and_then(num);
            if let (Some(cx), Some(cy), Some(bw), Some(bh), Some(rot)) = (
                campo("cx"),
                campo("cy"),
                campo("width"),
                campo("height"),
                campo("rotation"),
            ) {
                annotations.push(create_annotation(
                    class_id,
                    "obb",
                    json!({"x": cx, "y": cy, "width": bw, "height": bh, "rotation": rot}),
                ));
                tipos.obb += 1;
                continue;
            }
        }

        // Keypoints
        if let Some(kps) = ann
            .get("keypoints")
            .and_then(|k| k.as_array())
            .filter(|k| !k.is_empty())
        {
            let es_landmarks = ann
                .get("annotix_landmarks")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let nombres = kpt_names.get(&class_id);
            let mut points = Vec::new();
            for (i, c) in kps.chunks_exact(3).enumerate() {
                let (x, y, v) = (
                    num(&c[0]).unwrap_or(0.0),
                    num(&c[1]).unwrap_or(0.0),
                    num(&c[2]).unwrap_or(0.0),
                );
                let name = nombres
                    .and_then(|n| n.get(i).cloned())
                    .unwrap_or_else(|| format!("keypoint_{}", i));
                if es_landmarks {
                    if v > 0.0 {
                        points.push(json!({"x": x, "y": y, "name": name}));
                    }
                } else {
                    // v: 0 = sin marcar, 1 = marcado pero oculto, 2 = visible.
                    let (x, y) = if v > 0.0 { (x, y) } else { (0.0, 0.0) };
                    points.push(json!({"x": x, "y": y, "visible": v >= 2.0, "name": name}));
                }
            }
            if points.is_empty() {
                malas += 1;
                continue;
            }
            if es_landmarks {
                annotations.push(create_annotation(
                    class_id,
                    "landmarks",
                    json!({ "points": points }),
                ));
                tipos.landmarks += 1;
            } else {
                let mut data = json!({
                    "skeletonType": skeleton_type(points.len()),
                    "points": points,
                });
                if let Some(b) = caja {
                    data["x"] = json!(b[0]);
                    data["y"] = json!(b[1]);
                    data["width"] = json!(b[2]);
                    data["height"] = json!(b[3]);
                }
                annotations.push(create_annotation(class_id, "keypoints", data));
                tipos.keypoints += 1;
            }
            continue;
        }

        // Segmentación
        match ann.get("segmentation") {
            // Polígonos: una instancia puede tener varias partes; cada una es
            // un polígono. Antes solo se leía la primera.
            Some(serde_json::Value::Array(partes)) if !partes.is_empty() => {
                let mut alguna = false;
                for parte in partes {
                    let Some(flat) = parte.as_array() else {
                        continue;
                    };
                    let v: Option<Vec<f64>> = flat.iter().map(num).collect();
                    let Some(v) = v.filter(|v| v.len() >= 6 && v.len() % 2 == 0) else {
                        continue;
                    };
                    let points: Vec<_> = v
                        .chunks_exact(2)
                        .map(|c| json!({"x": c[0].clamp(0.0, w), "y": c[1].clamp(0.0, h)}))
                        .collect();
                    annotations.push(create_annotation(
                        class_id,
                        "polygon",
                        json!({"points": points, "closed": true}),
                    ));
                    tipos.polygon += 1;
                    alguna = true;
                }
                if alguna {
                    continue;
                }
            }
            // RLE sin comprimir. El comprimido (`counts` como cadena) no se lee.
            Some(serde_json::Value::Object(rle)) => {
                let size: Vec<usize> = rle
                    .get("size")
                    .and_then(|s| s.as_array())
                    .map(|s| s.iter().filter_map(|n| n.as_u64().map(|n| n as usize)).collect())
                    .unwrap_or_default();
                let counts: Option<Vec<u64>> = rle
                    .get("counts")
                    .and_then(|c| c.as_array())
                    .map(|c| c.iter().filter_map(|n| n.as_u64()).collect());
                let png = match (size.as_slice(), counts) {
                    ([rh, rw], Some(c)) if *rw == width as usize && *rh == height as usize => {
                        rle_a_png(&c, *rw, *rh)
                    }
                    _ => None,
                };
                match png {
                    Some(png) => {
                        annotations.push(create_annotation(
                            class_id,
                            "mask",
                            json!({ "base64png": png }),
                        ));
                        tipos.mask += 1;
                    }
                    None => malas += 1,
                }
                continue;
            }
            _ => {}
        }

        // Caja
        match caja {
            Some(b) => {
                annotations.push(create_annotation(
                    class_id,
                    "bbox",
                    json!({"x": b[0], "y": b[1], "width": b[2], "height": b[3]}),
                ));
                tipos.bbox += 1;
            }
            None => malas += 1,
        }
    }

    (annotations, malas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::coco::convert_annotation;

    fn ida_y_vuelta(tipo: &str, data: serde_json::Value) -> AnnotationEntry {
        let ann = create_annotation(7, tipo, data);
        // Categoría COCO 3 = clase en la posición 2.
        let coco = convert_annotation(&ann, 1, 1, 3, 200, 100).expect("exporta");
        let cat_idx = HashMap::from([(1, 0), (2, 1), (3, 2)]);
        let nombres = HashMap::from([(2, vec!["nose".to_string(), "left_eye".to_string()])]);
        let mut tipos = Tipos::default();
        let (anns, malas) =
            parse_coco_annotations(&[&coco], &cat_idx, &nombres, 200, 100, &mut tipos);
        assert_eq!(malas, 0);
        assert_eq!(anns.len(), 1);
        assert_eq!(anns[0].class_id, 2, "la clase vuelve a su posición");
        assert_eq!(anns[0].annotation_type, tipo);
        anns.into_iter().next().unwrap()
    }

    #[test]
    fn caja_poligono_y_obb_sobreviven_a_la_ida_y_vuelta() {
        let a = ida_y_vuelta("bbox", json!({"x": 10.0, "y": 20.0, "width": 50.0, "height": 40.0}));
        assert_eq!(a.data, json!({"x": 10.0, "y": 20.0, "width": 50.0, "height": 40.0}));

        let a = ida_y_vuelta(
            "polygon",
            json!({"points": [{"x": 1.0, "y": 2.0}, {"x": 30.0, "y": 2.0}, {"x": 30.0, "y": 40.0}]}),
        );
        assert_eq!(a.data["points"][2], json!({"x": 30.0, "y": 40.0}));

        let obb = json!({"x": 100.0, "y": 50.0, "width": 40.0, "height": 20.0, "rotation": 33.0});
        let a = ida_y_vuelta("obb", obb.clone());
        assert_eq!(a.data, obb);
    }

    #[test]
    fn keypoints_conservan_nombres_y_visibilidad() {
        let a = ida_y_vuelta(
            "keypoints",
            json!({"points": [
                {"x": 20.0, "y": 10.0, "visible": true, "name": "nose"},
                {"x": 40.0, "y": 30.0, "visible": false, "name": "left_eye"},
            ]}),
        );
        let p = &a.data["points"];
        assert_eq!(p[0], json!({"x": 20.0, "y": 10.0, "visible": true, "name": "nose"}));
        assert_eq!(p[1], json!({"x": 40.0, "y": 30.0, "visible": false, "name": "left_eye"}));
    }

    #[test]
    fn mascara_va_y_vuelve_por_rle() {
        // Máscara 200×100 con un rectángulo 10..20 × 5..15.
        let mut img = image::RgbaImage::new(200, 100);
        for y in 5..15 {
            for x in 10..20 {
                img.put_pixel(x, y, image::Rgba([255, 0, 0, 255]));
            }
        }
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());

        let a = ida_y_vuelta("mask", json!({ "base64png": b64 }));
        let bits = crate::training::dataset::decodificar_mascara(
            a.data["base64png"].as_str().unwrap(),
            200,
            100,
        )
        .unwrap();
        assert_eq!(bits.iter().filter(|b| **b).count(), 100);
        assert!(bits[5 * 200 + 10] && bits[14 * 200 + 19]);
        assert!(!bits[4 * 200 + 10] && !bits[5 * 200 + 20]);
    }

    #[test]
    fn categoria_desconocida_se_cuenta() {
        let coco = json!({"category_id": 99, "bbox": [0, 0, 10, 10]});
        let mut tipos = Tipos::default();
        let (anns, malas) = parse_coco_annotations(
            &[&coco],
            &HashMap::from([(1, 0)]),
            &HashMap::new(),
            200,
            100,
            &mut tipos,
        );
        assert!(anns.is_empty());
        assert_eq!(malas, 1);
    }
}
