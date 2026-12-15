//! Etiquetas YOLO (`.txt` de ultralytics): un solo generador para la exportación
//! y para el dataset de entrenamiento.
//!
//! Había dos copias, una en `export/yolo.rs` y otra en `training/dataset.rs`, y
//! cada una fallaba a su manera: la exportación no escribía polígonos ni
//! keypoints y usaba el `class_id` crudo; las dos convertían un OBB en su caja
//! envolvente. Un `.txt` vacío no es "sin datos" para ultralytics: es una imagen
//! de fondo. Por eso este módulo además cuenta lo que no pudo escribir.
//!
//! Reglas comunes:
//! - El índice de clase es la posición en `classes`, nunca el `class_id`
//!   (ultralytics exige `0..nc-1`, y los ids del proyecto dejan huecos al borrar).
//! - Todas las coordenadas van normalizadas y recortadas a `[0, 1]`; ultralytics
//!   descarta la imagen entera si alguna se sale.

use super::{parse_bbox, parse_keypoints, parse_obb, parse_polygon};
use crate::store::project_file::{ClassDef, ImageEntry};
use crate::utils::converters::obb_corners;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YoloTask {
    Detect,
    Segment,
    Obb,
    Pose,
}

impl YoloTask {
    /// Tarea de entrenamiento de ultralytics → formato de etiqueta.
    pub fn from_training_task(task: &str) -> Self {
        match task {
            "segment" => Self::Segment,
            "obb" => Self::Obb,
            "pose" => Self::Pose,
            _ => Self::Detect,
        }
    }

    /// Formato de etiqueta que corresponde a un tipo de proyecto al exportar.
    pub fn for_project_type(project_type: &str) -> Self {
        match project_type {
            "instance-segmentation" | "polygon" => Self::Segment,
            "obb" => Self::Obb,
            "keypoints" => Self::Pose,
            _ => Self::Detect,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Self::Detect => "detect",
            Self::Segment => "segment",
            Self::Obb => "obb",
            Self::Pose => "pose",
        }
    }
}

/// Esquema de keypoints del dataset: cuántos puntos tiene cada instancia y cómo
/// se llaman. Ultralytics lo necesita en `data.yaml` (`kpt_shape`) y todas las
/// etiquetas tienen que tener exactamente ese número de puntos.
#[derive(Clone, Debug, PartialEq)]
pub struct PoseSchema {
    pub names: Vec<String>,
}

impl PoseSchema {
    /// Lo deduce de las anotaciones: gana el número de puntos más frecuente y
    /// los nombres de la primera anotación que lo tenga. `None` si no hay
    /// ninguna anotación de keypoints.
    pub fn deducir(images: &[ImageEntry]) -> Option<Self> {
        let mut cuenta: std::collections::BTreeMap<usize, usize> = Default::default();
        for ann in images.iter().flat_map(|i| i.annotations.iter()) {
            if ann.annotation_type != "keypoints" {
                continue;
            }
            if let Some(kp) = parse_keypoints(&ann.data) {
                *cuenta.entry(kp.points.len()).or_default() += 1;
            }
        }
        // Empate: el de más puntos (BTreeMap recorre en orden y `max_by_key`
        // se queda con el último máximo).
        let (&n, _) = cuenta.iter().max_by_key(|(_, &veces)| veces)?;
        let names = images
            .iter()
            .flat_map(|i| i.annotations.iter())
            .filter(|a| a.annotation_type == "keypoints")
            .filter_map(|a| parse_keypoints(&a.data))
            .find(|kp| kp.points.len() == n)
            .map(|kp| kp.points.into_iter().map(|p| p.name).collect())?;
        Some(Self { names })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Índices para el volteo horizontal: cada punto `left_x` se intercambia con
    /// su `right_x`; los demás se quedan. Sin esto ultralytics voltea la imagen
    /// y deja la mano izquierda etiquetada como izquierda.
    pub fn flip_idx(&self) -> Vec<usize> {
        let norm: Vec<String> = self.names.iter().map(|n| n.to_lowercase()).collect();
        norm.iter()
            .enumerate()
            .map(|(i, n)| {
                let espejo = if n.contains("left") {
                    Some(n.replace("left", "right"))
                } else if n.contains("right") {
                    Some(n.replace("right", "left"))
                } else {
                    None
                };
                espejo
                    .and_then(|e| norm.iter().position(|o| *o == e))
                    .unwrap_or(i)
            })
            .collect()
    }

    /// Líneas de `data.yaml` que describen el esquema.
    pub fn yaml_lines(&self) -> Vec<String> {
        let flip: Vec<String> = self.flip_idx().iter().map(|i| i.to_string()).collect();
        let mut lines = vec![
            String::new(),
            format!("kpt_shape: [{}, 3]", self.len()),
            format!("flip_idx: [{}]", flip.join(", ")),
            "kpt_names:".to_string(),
            "  0:".to_string(),
        ];
        for name in &self.names {
            lines.push(format!("    - {}", yaml_str(name)));
        }
        lines
    }
}

/// Escalar YAML entre comillas dobles: un nombre de clase como `no`, `1:2` o
/// `# tumor` es otra cosa si va sin comillas.
pub fn yaml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Etiqueta de una imagen, con la cuenta de lo que quedó fuera.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Etiqueta {
    pub texto: String,
    /// Anotaciones escritas.
    pub escritas: usize,
    /// Anotaciones que este formato no sabe escribir (una máscara en detección,
    /// un polígono en pose…) o cuya geometría es inválida.
    pub omitidas: usize,
}

fn n01(v: f64, total: f64) -> f64 {
    if total <= 0.0 || !v.is_finite() {
        return 0.0;
    }
    (v / total).clamp(0.0, 1.0)
}

/// Caja `xc yc w h` normalizada a partir de esquinas en píxeles, recortada a la
/// imagen. `None` si tras recortar no queda área.
fn caja(min_x: f64, min_y: f64, max_x: f64, max_y: f64, w: f64, h: f64) -> Option<[f64; 4]> {
    if ![min_x, min_y, max_x, max_y].iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (x1, x2) = (min_x.min(max_x).clamp(0.0, w), min_x.max(max_x).clamp(0.0, w));
    let (y1, y2) = (min_y.min(max_y).clamp(0.0, h), min_y.max(max_y).clamp(0.0, h));
    if x2 - x1 <= 0.0 || y2 - y1 <= 0.0 {
        return None;
    }
    Some([
        (x1 + x2) / 2.0 / w,
        (y1 + y2) / 2.0 / h,
        (x2 - x1) / w,
        (y2 - y1) / h,
    ])
}

fn envolvente(points: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    if points.is_empty() {
        return None;
    }
    let mut r = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in points {
        r = (r.0.min(x), r.1.min(y), r.2.max(x), r.3.max(y));
    }
    Some(r)
}

fn linea_puntos(idx: usize, points: &[(f64, f64)], w: f64, h: f64) -> Option<String> {
    if points.len() < 3 || points.iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
        return None;
    }
    let mut parts = vec![idx.to_string()];
    for &(x, y) in points {
        parts.push(format!("{:.6} {:.6}", n01(x, w), n01(y, h)));
    }
    Some(parts.join(" "))
}

fn linea_caja(idx: usize, c: [f64; 4]) -> String {
    format!("{} {:.6} {:.6} {:.6} {:.6}", idx, c[0], c[1], c[2], c[3])
}

/// Genera la etiqueta de `image` para `task`.
///
/// `pose` solo se usa con `YoloTask::Pose`: las anotaciones con otro número de
/// puntos se omiten, porque una línea de longitud distinta invalida el archivo.
pub fn generar(
    image: &ImageEntry,
    classes: &[ClassDef],
    task: YoloTask,
    pose: Option<&PoseSchema>,
) -> Etiqueta {
    let (w, h) = (image.width as f64, image.height as f64);
    let mut out = Etiqueta::default();
    let mut lines: Vec<String> = Vec::new();

    for ann in &image.annotations {
        let Some(idx) = classes.iter().position(|c| c.id == ann.class_id) else {
            out.omitidas += 1;
            continue;
        };
        let tipo = ann.annotation_type.as_str();

        // Geometría de la anotación como polígono de esquinas, cuando la tiene.
        let rect = || {
            parse_bbox(&ann.data).map(|b| {
                vec![
                    (b.x, b.y),
                    (b.x + b.width, b.y),
                    (b.x + b.width, b.y + b.height),
                    (b.x, b.y + b.height),
                ]
            })
        };
        let rot = || {
            parse_obb(&ann.data)
                .map(|o| obb_corners(o.x, o.y, o.width, o.height, o.rotation).to_vec())
        };
        let poli = || parse_polygon(&ann.data).map(|p| p.points);

        let linea: Option<String> = match task {
            YoloTask::Detect => {
                let pts = match tipo {
                    "bbox" => rect(),
                    "obb" => rot(),
                    "polygon" => poli(),
                    _ => None,
                };
                pts.and_then(|p| envolvente(&p))
                    .and_then(|(a, b, c, d)| caja(a, b, c, d, w, h))
                    .map(|c| linea_caja(idx, c))
            }
            YoloTask::Segment => {
                let pts = match tipo {
                    "polygon" => poli(),
                    "bbox" => rect(),
                    "obb" => rot(),
                    _ => None,
                };
                pts.and_then(|p| linea_puntos(idx, &p, w, h))
            }
            YoloTask::Obb => {
                let pts = match tipo {
                    "obb" => rot(),
                    "bbox" => rect(),
                    _ => None,
                };
                pts.and_then(|p| linea_puntos(idx, &p, w, h))
            }
            YoloTask::Pose => match (tipo, pose, parse_keypoints(&ann.data)) {
                ("keypoints", Some(schema), Some(kp)) if kp.points.len() == schema.len() => {
                    // La caja: la de la anotación si la trae; si no, la
                    // envolvente de los puntos marcados.
                    let marcados: Vec<(f64, f64)> = kp
                        .points
                        .iter()
                        .filter(|p| p.visible || p.x != 0.0 || p.y != 0.0)
                        .map(|p| (p.x, p.y))
                        .collect();
                    let c = match parse_bbox(&ann.data) {
                        Some(b) => caja(b.x, b.y, b.x + b.width, b.y + b.height, w, h),
                        None => envolvente(&marcados)
                            .and_then(|(a, b, c, d)| caja(a, b, c, d, w, h)),
                    };
                    c.map(|c| {
                        let mut parts = vec![linea_caja(idx, c)];
                        for p in &kp.points {
                            // 2 = visible, 1 = marcado pero oculto, 0 = sin marcar.
                            let v = if p.visible {
                                2
                            } else if p.x != 0.0 || p.y != 0.0 {
                                1
                            } else {
                                0
                            };
                            if v == 0 {
                                parts.push("0.000000 0.000000 0".to_string());
                            } else {
                                parts.push(format!("{:.6} {:.6} {}", n01(p.x, w), n01(p.y, h), v));
                            }
                        }
                        parts.join(" ")
                    })
                }
                _ => None,
            },
        };

        match linea {
            Some(l) => {
                lines.push(l);
                out.escritas += 1;
            }
            None => out.omitidas += 1,
        }
    }

    out.texto = lines.join("\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::project_file::AnnotationEntry;
    use serde_json::json;

    fn cls(id: i64, name: &str) -> ClassDef {
        ClassDef {
            id,
            name: name.to_string(),
            color: "#fff".to_string(),
            description: None,
        }
    }

    fn ann(tipo: &str, class_id: i64, data: serde_json::Value) -> AnnotationEntry {
        serde_json::from_value(json!({
            "id": "a", "type": tipo, "classId": class_id, "data": data,
        }))
        .unwrap()
    }

    fn img(anns: Vec<AnnotationEntry>) -> ImageEntry {
        let mut image: ImageEntry = serde_json::from_value(json!({
            "id": "i", "name": "i.png", "file": "i.png",
            "width": 200, "height": 100,
            "uploaded": 0.0, "annotated": null, "status": "annotated",
            "annotations": [],
        }))
        .unwrap();
        image.annotations = anns;
        image
    }

    fn nums(linea: &str) -> Vec<f64> {
        linea.split(' ').map(|v| v.parse().unwrap()).collect()
    }

    #[test]
    fn el_indice_es_la_posicion_y_no_el_id() {
        // Ids con huecos (0, 2, 5), como quedan tras borrar clases.
        let classes = [cls(0, "a"), cls(2, "b"), cls(5, "c")];
        let image = img(vec![ann(
            "bbox",
            5,
            json!({"x": 50, "y": 25, "width": 100, "height": 50}),
        )]);
        let e = generar(&image, &classes, YoloTask::Detect, None);
        assert_eq!(e.texto, "2 0.500000 0.500000 0.500000 0.500000");
        assert_eq!((e.escritas, e.omitidas), (1, 0));
    }

    #[test]
    fn segmentacion_escribe_el_poligono() {
        let classes = [cls(0, "a")];
        let image = img(vec![ann(
            "polygon",
            0,
            json!({"points": [{"x": 0, "y": 0}, {"x": 100, "y": 0}, {"x": 100, "y": 50}]}),
        )]);
        let e = generar(&image, &classes, YoloTask::Segment, None);
        assert_eq!(
            nums(&e.texto),
            vec![0.0, 0.0, 0.0, 0.5, 0.0, 0.5, 0.5]
        );
    }

    #[test]
    fn obb_conserva_la_rotacion() {
        let classes = [cls(0, "a")];
        // Centro (100, 50), 40×20, girado 90°: las esquinas pasan a ocupar
        // 20 de ancho y 40 de alto.
        let image = img(vec![ann(
            "obb",
            0,
            json!({"x": 100, "y": 50, "width": 40, "height": 20, "rotation": 90}),
        )]);
        let e = generar(&image, &classes, YoloTask::Obb, None);
        let v = nums(&e.texto);
        assert_eq!(v.len(), 9);
        let xs: Vec<f64> = (0..4).map(|i| v[1 + 2 * i] * 200.0).collect();
        let ys: Vec<f64> = (0..4).map(|i| v[2 + 2 * i] * 100.0).collect();
        let ancho = xs.iter().cloned().fold(f64::MIN, f64::max)
            - xs.iter().cloned().fold(f64::MAX, f64::min);
        let alto = ys.iter().cloned().fold(f64::MIN, f64::max)
            - ys.iter().cloned().fold(f64::MAX, f64::min);
        assert!((ancho - 20.0).abs() < 1e-3, "ancho {ancho}");
        assert!((alto - 40.0).abs() < 1e-3, "alto {alto}");
    }

    #[test]
    fn la_caja_se_recorta_a_la_imagen() {
        let classes = [cls(0, "a")];
        let image = img(vec![ann(
            "bbox",
            0,
            json!({"x": -50, "y": 50, "width": 100, "height": 100}),
        )]);
        let e = generar(&image, &classes, YoloTask::Detect, None);
        // Queda x 0..50, y 50..100.
        assert_eq!(e.texto, "0 0.125000 0.750000 0.250000 0.500000");
    }

    #[test]
    fn lo_que_no_cabe_en_el_formato_se_cuenta() {
        let classes = [cls(0, "a")];
        let image = img(vec![
            ann("mask", 0, json!({"base64png": "x"})),
            ann("bbox", 9, json!({"x": 0, "y": 0, "width": 10, "height": 10})),
            ann("bbox", 0, json!({"x": 500, "y": 500, "width": 10, "height": 10})),
        ]);
        let e = generar(&image, &classes, YoloTask::Detect, None);
        assert_eq!(e.texto, "");
        assert_eq!((e.escritas, e.omitidas), (0, 3));
    }

    fn kps(n: usize) -> serde_json::Value {
        let nombres = ["nose", "left_eye", "right_eye"];
        let pts: Vec<_> = (0..n)
            .map(|i| {
                json!({
                    "x": 20 + 10 * i, "y": 10 + 5 * i,
                    "visible": i != 1,
                    "name": nombres[i % 3],
                })
            })
            .collect();
        json!({ "points": pts })
    }

    #[test]
    fn pose_escribe_caja_y_puntos() {
        let classes = [cls(3, "persona")];
        let images = vec![img(vec![ann("keypoints", 3, kps(3))])];
        let schema = PoseSchema::deducir(&images).unwrap();
        assert_eq!(schema.names, ["nose", "left_eye", "right_eye"]);
        assert_eq!(schema.flip_idx(), [0, 2, 1]);

        let e = generar(&images[0], &classes, YoloTask::Pose, Some(&schema));
        let v = nums(&e.texto);
        assert_eq!(v.len(), 5 + 3 * 3);
        // Caja = envolvente de (20,10) (30,15) (40,20).
        assert_eq!(&v[..5], &[0.0, 0.15, 0.15, 0.1, 0.1]);
        assert_eq!(&v[5..8], &[0.1, 0.1, 2.0]);
        assert_eq!(v[10], 1.0, "el punto oculto lleva visibilidad 1");
    }

    #[test]
    fn pose_omite_instancias_con_otro_numero_de_puntos() {
        let classes = [cls(0, "p")];
        let images = vec![img(vec![
            ann("keypoints", 0, kps(3)),
            ann("keypoints", 0, kps(3)),
            ann("keypoints", 0, kps(2)),
        ])];
        let schema = PoseSchema::deducir(&images).unwrap();
        assert_eq!(schema.len(), 3);
        let e = generar(&images[0], &classes, YoloTask::Pose, Some(&schema));
        assert_eq!((e.escritas, e.omitidas), (2, 1));
    }

    #[test]
    fn yaml_str_escapa() {
        assert_eq!(yaml_str("no"), "\"no\"");
        assert_eq!(yaml_str("a \"b\" \\ c"), "\"a \\\"b\\\" \\\\ c\"");
    }
}
