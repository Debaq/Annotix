use serde_json::json;
use std::io::Write;
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use super::yolo_label::PoseSchema;
use super::{
    add_image_to_zip, parse_bbox, parse_keypoints, parse_landmarks, parse_mask, parse_obb,
    parse_polygon,
};
use crate::store::project_file::{AnnotationEntry, ImageEntry, ProjectFile};
use crate::utils::converters::{obb_corners, polygon_area};

/// COCO-17 skeleton data
const COCO17_POINTS: &[&str] = &[
    "nose",
    "left_eye",
    "right_eye",
    "left_ear",
    "right_ear",
    "left_shoulder",
    "right_shoulder",
    "left_elbow",
    "right_elbow",
    "left_wrist",
    "right_wrist",
    "left_hip",
    "right_hip",
    "left_knee",
    "right_knee",
    "left_ankle",
    "right_ankle",
];

const COCO17_CONNECTIONS: &[[usize; 2]] = &[
    [0, 1],
    [0, 2],
    [1, 3],
    [2, 4],
    [0, 5],
    [0, 6],
    [5, 6],
    [5, 7],
    [7, 9],
    [6, 8],
    [8, 10],
    [5, 11],
    [6, 12],
    [11, 12],
    [11, 13],
    [13, 15],
    [12, 14],
    [14, 16],
];

pub fn export<F: Fn(f64)>(
    project: &ProjectFile,
    images: &[ImageEntry],
    images_dir: &Path,
    file: std::fs::File,
    emit_progress: F,
) -> Result<(), String> {
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let now = chrono::Utc::now().to_rfc3339();

    // Esquema de puntos: sale de las anotaciones, no de una lista fija. Un
    // proyecto con manos de 21 puntos no puede declarar los 17 de COCO.
    let pose = PoseSchema::deducir(images);
    let landmark_names: Vec<String> = images
        .iter()
        .flat_map(|i| i.annotations.iter())
        .filter(|a| a.annotation_type == "landmarks")
        .filter_map(|a| parse_landmarks(&a.data))
        .max_by_key(|l| l.points.len())
        .map(|l| l.points.into_iter().map(|p| p.name).collect())
        .unwrap_or_default();

    // Categorías con id 1..N (posición + 1). COCO reserva el 0 en muchas
    // herramientas, y el importador de esta app resta 1: con los ids del
    // proyecto (0-based y con huecos) la primera clase se perdía al reimportar.
    let categories: Vec<serde_json::Value> = project
        .classes
        .iter()
        .enumerate()
        .map(|(idx, cls)| {
            let mut cat = json!({
                "id": idx as i64 + 1,
                "name": cls.name,
                "supercategory": "none"
            });
            if let Some(schema) = &pose {
                cat["keypoints"] = json!(schema.names);
                cat["skeleton"] = if schema.names.len() == COCO17_POINTS.len()
                    && schema.names.iter().map(String::as_str).eq(COCO17_POINTS.iter().copied())
                {
                    // COCO numera el esqueleto desde 1.
                    json!(COCO17_CONNECTIONS
                        .iter()
                        .map(|c| [c[0] + 1, c[1] + 1])
                        .collect::<Vec<_>>())
                } else {
                    json!([])
                };
            } else if !landmark_names.is_empty() {
                cat["keypoints"] = json!(landmark_names);
                cat["skeleton"] = json!([]);
            }
            cat
        })
        .collect();

    let mut coco_images = Vec::new();
    let mut coco_annotations = Vec::new();
    let mut annotation_id = 1_i64;
    let mut omitidas = 0usize;
    let total = images.len() as f64;

    for (i, image) in images.iter().enumerate() {
        let image_id = (i + 1) as i64;

        coco_images.push(json!({
            "id": image_id,
            "width": image.width,
            "height": image.height,
            "file_name": image.name,
            "date_captured": now,
        }));

        // Add image to ZIP
        add_image_to_zip(&mut zip, "images", image, images_dir)?;

        // Process annotations
        for ann in &image.annotations {
            let Some(idx) = project.classes.iter().position(|c| c.id == ann.class_id) else {
                omitidas += 1;
                continue;
            };
            match convert_annotation(
                ann,
                image_id,
                annotation_id,
                idx as i64 + 1,
                image.width,
                image.height,
            ) {
                Some(coco_ann) => {
                    coco_annotations.push(coco_ann);
                    annotation_id += 1;
                }
                None => omitidas += 1,
            }
        }

        emit_progress(((i + 1) as f64 / total) * 100.0);
    }

    if coco_annotations.is_empty() {
        return Err(
            "Ninguna anotación del proyecto se puede escribir en COCO. \
             Elige otro formato de exportación."
                .to_string(),
        );
    }
    if omitidas > 0 {
        log::warn!("Exportación COCO: {} anotaciones omitidas", omitidas);
    }

    let dataset = json!({
        "info": {
            "description": format!("{} - COCO format dataset", project.name),
            "version": "1.0",
            "year": chrono::Utc::now().format("%Y").to_string().parse::<i32>().unwrap_or(2026),
            "contributor": "Annotix - TecMedHub FabLab",
            "date_created": now,
        },
        "licenses": [],
        "images": coco_images,
        "annotations": coco_annotations,
        "categories": categories,
    });

    let json_content = serde_json::to_string_pretty(&dataset).map_err(|e| e.to_string())?;
    zip.start_file("annotations.json", options)
        .map_err(|e| e.to_string())?;
    zip.write_all(json_content.as_bytes())
        .map_err(|e| e.to_string())?;

    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// Convierte una anotación a COCO. `category_id` es la posición de la clase en
/// el proyecto más uno.
pub(crate) fn convert_annotation(
    ann: &AnnotationEntry,
    image_id: i64,
    annotation_id: i64,
    category_id: i64,
    img_width: u32,
    img_height: u32,
) -> Option<serde_json::Value> {
    let mut base = json!({
        "id": annotation_id,
        "image_id": image_id,
        "category_id": category_id,
        "iscrowd": 0,
    });

    // Procedencia bajo un prefijo propio. COCO admite campos extra por anotación
    // y los lectores ajenos los ignoran, así que el dataset sale sabiendo de dónde
    // vino cada caja en vez de perderlo en la exportación.
    base["annotix_origin"] = json!(ann.origen());
    if let Some(m) = &ann.model_id {
        base["annotix_model_id"] = json!(m);
    }
    if let Some(r) = &ann.review {
        base["annotix_review"] = json!(r);
    }
    if let Some(c) = ann.confidence {
        base["annotix_confidence"] = json!(c);
    }

    // Caja y área a partir de un conjunto de puntos.
    fn envolvente(points: &[(f64, f64)]) -> Option<[f64; 4]> {
        if points.is_empty() {
            return None;
        }
        let min_x = points.iter().map(|p| p.0).fold(f64::MAX, f64::min);
        let min_y = points.iter().map(|p| p.1).fold(f64::MAX, f64::min);
        let max_x = points.iter().map(|p| p.0).fold(f64::MIN, f64::max);
        let max_y = points.iter().map(|p| p.1).fold(f64::MIN, f64::max);
        Some([min_x, min_y, max_x - min_x, max_y - min_y])
    }

    match ann.annotation_type.as_str() {
        "bbox" => {
            let bbox = parse_bbox(&ann.data)?;
            base["bbox"] = json!([bbox.x, bbox.y, bbox.width, bbox.height]);
            base["area"] = json!(bbox.width * bbox.height);
            Some(base)
        }
        "polygon" => {
            let poly = parse_polygon(&ann.data)?;
            let flat: Vec<f64> = poly.points.iter().flat_map(|&(x, y)| [x, y]).collect();
            base["segmentation"] = json!([flat]);
            let b = envolvente(&poly.points)?;
            base["bbox"] = json!(b);
            base["area"] = json!(polygon_area(&poly.points));
            Some(base)
        }
        "keypoints" => {
            let kps = parse_keypoints(&ann.data)?;
            let mut flat = Vec::new();
            let mut num_keypoints = 0;
            let mut marcados = Vec::new();

            for p in &kps.points {
                // 2 = visible, 1 = marcado pero oculto, 0 = sin marcar. Antes
                // un punto oculto salía con v=0 y sus coordenadas, que COCO
                // lee como "no etiquetado".
                let v = if p.visible {
                    2.0
                } else if p.x != 0.0 || p.y != 0.0 {
                    1.0
                } else {
                    0.0
                };
                if v > 0.0 {
                    flat.extend([p.x, p.y, v]);
                    num_keypoints += 1;
                    marcados.push((p.x, p.y));
                } else {
                    flat.extend([0.0, 0.0, 0.0]);
                }
            }

            base["keypoints"] = json!(flat);
            base["num_keypoints"] = json!(num_keypoints);

            let b = match parse_bbox(&ann.data) {
                Some(b) => Some([b.x, b.y, b.width, b.height]),
                None => envolvente(&marcados),
            }?;
            base["bbox"] = json!(b);
            base["area"] = json!(b[2] * b[3]);
            Some(base)
        }
        "landmarks" => {
            let lm = parse_landmarks(&ann.data)?;
            let pts: Vec<(f64, f64)> = lm.points.iter().map(|p| (p.x, p.y)).collect();
            let flat: Vec<f64> = pts.iter().flat_map(|&(x, y)| [x, y, 2.0]).collect();
            base["keypoints"] = json!(flat);
            base["num_keypoints"] = json!(pts.len());
            base["annotix_landmarks"] = json!(true);
            let b = envolvente(&pts)?;
            base["bbox"] = json!(b);
            base["area"] = json!(b[2] * b[3]);
            Some(base)
        }
        "obb" => {
            let obb = parse_obb(&ann.data)?;
            let corners = obb_corners(obb.x, obb.y, obb.width, obb.height, obb.rotation);
            let b = envolvente(&corners)?;
            base["bbox"] = json!(b);
            base["area"] = json!(obb.width * obb.height);
            // COCO no tiene cajas rotadas. La caja es la envolvente, pero la
            // rotación no se pierde: las cuatro esquinas van como polígono y
            // los parámetros originales en un campo propio.
            let flat: Vec<f64> = corners.iter().flat_map(|&(x, y)| [x, y]).collect();
            base["segmentation"] = json!([flat]);
            base["annotix_obb"] = json!({
                "cx": obb.x, "cy": obb.y,
                "width": obb.width, "height": obb.height,
                "rotation": obb.rotation,
            });
            Some(base)
        }
        "mask" => {
            let mask = parse_mask(&ann.data)?;
            let bits = crate::training::dataset::decodificar_mascara(
                &mask.base64png,
                img_width,
                img_height,
            )
            .ok()?;
            let (w, h) = (img_width as usize, img_height as usize);
            // RLE sin comprimir de COCO: recorrido por columnas, empezando por
            // la cuenta de ceros.
            let mut counts: Vec<u64> = Vec::new();
            let (mut actual, mut run) = (false, 0u64);
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (usize::MAX, usize::MAX, 0, 0);
            let mut area = 0u64;
            for x in 0..w {
                for y in 0..h {
                    let v = bits[y * w + x];
                    if v {
                        area += 1;
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                    }
                    if v == actual {
                        run += 1;
                    } else {
                        counts.push(run);
                        actual = v;
                        run = 1;
                    }
                }
            }
            counts.push(run);
            if area == 0 {
                return None;
            }
            base["segmentation"] = json!({"size": [h, w], "counts": counts});
            base["bbox"] = json!([min_x, min_y, max_x - min_x + 1, max_y - min_y + 1]);
            base["area"] = json!(area);
            Some(base)
        }
        _ => None,
    }
}
