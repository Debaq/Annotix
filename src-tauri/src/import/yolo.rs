use serde_json::json;
use std::io::Read;
use zip::ZipArchive;

use super::{create_annotation, create_class, ImageImportData, ImportData};

/// Lo que se puede sacar de `data.yaml` sin un parser de YAML: los nombres de
/// clase y el esquema de keypoints. Basta para los `data.yaml` de ultralytics,
/// de Roboflow y los que escribe esta app.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct DataYaml {
    pub names: Vec<String>,
    /// `kpt_shape: [K, D]`
    pub kpt_shape: Option<(usize, usize)>,
    pub kpt_names: Vec<String>,
    /// `# Task: obb`, que escribe el exportador de esta app.
    pub task: Option<String>,
}

fn sin_comillas(v: &str) -> String {
    let v = v.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let mut out = String::new();
        let mut chars = v[1..v.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        }
        return out;
    }
    if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        return v[1..v.len() - 1].replace("''", "'");
    }
    // Sin comillas: un `#` precedido de espacio abre un comentario.
    match v.find(" #") {
        Some(pos) => v[..pos].trim().to_string(),
        None => v.to_string(),
    }
}

fn lista_en_linea(v: &str) -> Option<Vec<String>> {
    let v = v.trim();
    let inner = v.strip_prefix('[')?;
    let inner = &inner[..inner.rfind(']')?];
    Some(
        inner
            .split(',')
            .map(sin_comillas)
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

pub fn parse_data_yaml(content: &str) -> DataYaml {
    let mut out = DataYaml::default();
    // (índice, nombre) para la forma `0: gato`.
    let mut indexados: Vec<(usize, String)> = Vec::new();
    let mut seccion = "";

    for raw in content.lines() {
        let line = raw.trim_end();
        let t = line.trim_start();
        if let Some(c) = t.strip_prefix('#') {
            if let Some(task) = c.trim().strip_prefix("Task:") {
                out.task = Some(task.trim().to_lowercase());
            }
            continue;
        }
        if t.is_empty() {
            continue;
        }
        let sangrada = line.starts_with(' ') || line.starts_with('\t');

        if !sangrada {
            seccion = "";
            let Some((clave, valor)) = t.split_once(':') else {
                continue;
            };
            let valor = valor.trim();
            match clave.trim() {
                "names" => {
                    if let Some(l) = lista_en_linea(valor) {
                        out.names = l;
                    } else {
                        seccion = "names";
                    }
                }
                "kpt_shape" => {
                    if let Some(l) = lista_en_linea(valor) {
                        let n: Vec<usize> = l.iter().filter_map(|x| x.parse().ok()).collect();
                        if n.len() == 2 && n[0] > 0 && (n[1] == 2 || n[1] == 3) {
                            out.kpt_shape = Some((n[0], n[1]));
                        }
                    }
                }
                "kpt_names" | "keypoint_names" => seccion = "kpt_names",
                _ => {}
            }
            continue;
        }

        match seccion {
            "names" => {
                if let Some(item) = t.strip_prefix("- ") {
                    out.names.push(sin_comillas(item));
                } else if let Some((k, v)) = t.split_once(':') {
                    if let Ok(i) = k.trim().parse::<usize>() {
                        indexados.push((i, sin_comillas(v)));
                    }
                }
            }
            "kpt_names" => {
                // `0:` abre la lista de la clase 0; solo se lee esa.
                if let Some(item) = t.strip_prefix("- ") {
                    out.kpt_names.push(sin_comillas(item));
                } else if let Some((k, v)) = t.split_once(':') {
                    // Forma antigua de esta app: `0: nose`.
                    if k.trim().parse::<usize>().is_ok() && !v.trim().is_empty() {
                        out.kpt_names.push(sin_comillas(v));
                    }
                }
            }
            _ => {}
        }
    }

    if out.names.is_empty() && !indexados.is_empty() {
        indexados.sort_by_key(|(i, _)| *i);
        let n = indexados.last().map(|(i, _)| i + 1).unwrap_or(0);
        // Un índice de 10⁹ en un yaml roto no debe reservar memoria.
        if n <= 10_000 {
            out.names = (0..n).map(|i| format!("class_{}", i)).collect();
            for (i, name) in indexados {
                out.names[i] = name;
            }
        }
    }
    out
}

/// Qué hay en cada línea de las etiquetas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forma {
    Caja,
    Poligono,
    Obb,
    /// (puntos, dimensiones por punto)
    Pose(usize, usize),
}

impl Forma {
    pub fn project_type(self) -> &'static str {
        match self {
            Self::Caja => "bbox",
            Self::Poligono => "polygon",
            Self::Obb => "obb",
            Self::Pose(..) => "keypoints",
        }
    }
}

/// Deduce la forma de las etiquetas a partir de `data.yaml` y del número de
/// campos de las líneas. Mira todas las líneas que se le pasen: decidir por el
/// primer archivo fallaba cuando ese archivo era un fondo vacío.
pub fn deducir_forma<'a>(yaml: &DataYaml, lineas: impl Iterator<Item = &'a str>) -> Forma {
    if let Some((k, d)) = yaml.kpt_shape {
        return Forma::Pose(k, d);
    }
    let campos: Vec<usize> = lineas
        .map(|l| l.split_whitespace().count())
        .filter(|n| *n > 0)
        .collect();
    let largas: Vec<usize> = campos.iter().copied().filter(|n| *n > 5).collect();
    if largas.is_empty() {
        return Forma::Caja;
    }
    match yaml.task.as_deref() {
        Some("obb") => return Forma::Obb,
        Some("segment") => return Forma::Poligono,
        _ => {}
    }
    // 9 campos en todas las líneas largas y ninguna caja: cuatro esquinas.
    if largas.iter().all(|n| *n == 9) && largas.len() == campos.len() {
        return Forma::Obb;
    }
    Forma::Poligono
}

/// Ruta de la etiqueta que corresponde a una imagen: mismo camino cambiando la
/// última carpeta `images` por `labels` y la extensión por `.txt`. Cubre tanto
/// `images/a.jpg` como `images/train/a.jpg` y `train/images/a.jpg`.
fn ruta_etiqueta(image_path: &str) -> String {
    let mut partes: Vec<&str> = image_path.split('/').collect();
    if let Some(pos) = partes
        .iter()
        .rposition(|p| p.eq_ignore_ascii_case("images"))
    {
        partes[pos] = "labels";
    }
    replace_ext(&partes.join("/"), "txt")
}

fn es_imagen(path: &str) -> bool {
    let l = path.to_lowercase();
    [".jpg", ".jpeg", ".png", ".bmp", ".webp", ".tif", ".tiff", ".gif"]
        .iter()
        .any(|e| l.ends_with(e))
}

pub fn import_data(
    archive: &mut ZipArchive<std::fs::File>,
    _project_type: &str,
    _is_segmentation: bool,
) -> Result<ImportData, String> {
    let yaml = read_zip_text(archive, "data.yaml")
        .or_else(|_| read_zip_text(archive, "data.yml"))
        .map(|c| parse_data_yaml(&c))
        .unwrap_or_default();

    // Nombres de clase: `classes.txt` (una por línea, el índice es la línea) y,
    // si no está, `names` de `data.yaml`.
    let mut class_names: Vec<String> = read_zip_text(archive, "classes.txt")
        .map(|c| {
            c.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if class_names.is_empty() {
        class_names = yaml.names.clone();
    }
    if class_names.is_empty() {
        return Err(
            "No se encontraron nombres de clase (ni classes.txt ni names en data.yaml)".to_string(),
        );
    }
    let classes: Vec<_> = class_names
        .iter()
        .enumerate()
        .map(|(i, name)| create_class(i as i64, name, None))
        .collect();

    let image_files: Vec<String> = list_all_files(archive)
        .into_iter()
        .filter(|f| es_imagen(f) && f.split('/').any(|p| p.eq_ignore_ascii_case("images")))
        .collect();
    if image_files.is_empty() {
        return Err("No se encontraron imágenes en images/".to_string());
    }

    // Primera pasada: leer todas las etiquetas para decidir la forma.
    let mut etiquetas: Vec<Option<String>> = Vec::with_capacity(image_files.len());
    for image_path in &image_files {
        etiquetas.push(read_zip_text(archive, &ruta_etiqueta(image_path)).ok());
    }
    let forma = deducir_forma(
        &yaml,
        etiquetas.iter().flatten().flat_map(|c| c.lines()),
    );

    let mut warnings = Vec::new();
    let mut ilegibles = 0usize;
    let mut descartadas = 0usize;
    let mut images = Vec::new();

    for (image_path, etiqueta) in image_files.iter().zip(&etiquetas) {
        let image_name = image_path.rsplit('/').next().unwrap_or(image_path);
        if image_name.is_empty() {
            continue;
        }

        let image_data = match read_zip_bytes(archive, image_path) {
            Ok(data) => data,
            Err(_) => {
                ilegibles += 1;
                continue;
            }
        };

        // Una imagen corrupta no aborta toda la importación.
        let (width, height) = match get_image_dimensions(&image_data) {
            Ok(d) => d,
            Err(_) => {
                ilegibles += 1;
                continue;
            }
        };

        let annotations = match etiqueta {
            Some(content) => {
                let (anns, malas) =
                    parse_label_file(content, width, height, forma, classes.len(), &yaml.kpt_names);
                descartadas += malas;
                anns
            }
            None => Vec::new(),
        };

        images.push(ImageImportData {
            name: image_name.to_string(),
            data: image_data,
            width,
            height,
            annotations,
        });
    }

    if ilegibles > 0 {
        warnings.push(format!("{} imágenes ilegibles omitidas", ilegibles));
    }
    if descartadas > 0 {
        warnings.push(format!(
            "{} líneas de etiqueta descartadas (clase fuera de rango, formato inesperado o geometría vacía)",
            descartadas
        ));
    }

    Ok(ImportData {
        classes,
        images,
        warnings,
        project_type: Some(forma.project_type().to_string()),
    })
}

fn skeleton_type(n: usize) -> &'static str {
    match n {
        17 => "coco-17",
        33 => "mediapipe-33",
        21 => "mediapipe-hand-21",
        _ => "custom",
    }
}

/// Devuelve las anotaciones y cuántas líneas no vacías se descartaron.
pub(crate) fn parse_label_file(
    content: &str,
    img_width: u32,
    img_height: u32,
    forma: Forma,
    num_classes: usize,
    kpt_names: &[String],
) -> (Vec<crate::store::project_file::AnnotationEntry>, usize) {
    let mut annotations = Vec::new();
    let mut malas = 0usize;
    let w = img_width as f64;
    let h = img_height as f64;

    for line in content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        // Clase: entero dentro de rango. `0.0` aparece en algunos exportadores.
        let class_id = parts[0]
            .parse::<f64>()
            .ok()
            .filter(|c| c.is_finite() && *c >= 0.0 && c.fract() == 0.0)
            .map(|c| c as usize)
            .filter(|c| *c < num_classes);
        let nums: Option<Vec<f64>> = parts[1..]
            .iter()
            .map(|p| p.parse::<f64>().ok().filter(|v| v.is_finite()))
            .collect();
        let (Some(class_id), Some(v)) = (class_id, nums) else {
            malas += 1;
            continue;
        };
        let class_id = class_id as i64;

        // Caja `xc yc w h` normalizada → píxeles, recortada a la imagen.
        let caja = |v: &[f64]| -> Option<serde_json::Value> {
            let x1 = ((v[0] - v[2] / 2.0) * w).clamp(0.0, w);
            let y1 = ((v[1] - v[3] / 2.0) * h).clamp(0.0, h);
            let x2 = ((v[0] + v[2] / 2.0) * w).clamp(0.0, w);
            let y2 = ((v[1] + v[3] / 2.0) * h).clamp(0.0, h);
            (x2 > x1 && y2 > y1)
                .then(|| json!({"x": x1, "y": y1, "width": x2 - x1, "height": y2 - y1}))
        };
        let puntos = |v: &[f64]| -> Vec<(f64, f64)> {
            v.chunks_exact(2)
                .map(|c| ((c[0] * w).clamp(0.0, w), (c[1] * h).clamp(0.0, h)))
                .collect()
        };

        let ann = match (forma, v.len()) {
            (Forma::Caja, 4) | (Forma::Poligono, 4) => {
                caja(&v).map(|d| create_annotation(class_id, "bbox", d))
            }
            (Forma::Poligono, n) if n >= 6 && n % 2 == 0 => {
                let pts: Vec<_> = puntos(&v)
                    .into_iter()
                    .map(|(x, y)| json!({"x": x, "y": y}))
                    .collect();
                Some(create_annotation(
                    class_id,
                    "polygon",
                    json!({"points": pts, "closed": true}),
                ))
            }
            (Forma::Obb, 8) => {
                // Sin recortar: recortar una esquina deformaría el rectángulo.
                let p: Vec<(f64, f64)> =
                    v.chunks_exact(2).map(|c| (c[0] * w, c[1] * h)).collect();
                let cx = p.iter().map(|q| q.0).sum::<f64>() / 4.0;
                let cy = p.iter().map(|q| q.1).sum::<f64>() / 4.0;
                let bw = (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1);
                let bh = (p[2].0 - p[1].0).hypot(p[2].1 - p[1].1);
                let rot = (p[1].1 - p[0].1).atan2(p[1].0 - p[0].0).to_degrees();
                (bw > 0.0 && bh > 0.0).then(|| {
                    create_annotation(
                        class_id,
                        "obb",
                        json!({
                            "x": cx, "y": cy, "width": bw, "height": bh,
                            "rotation": rot.rem_euclid(360.0),
                        }),
                    )
                })
            }
            (Forma::Obb, 4) => caja(&v).map(|d| {
                let (x, y) = (d["x"].as_f64().unwrap_or(0.0), d["y"].as_f64().unwrap_or(0.0));
                let (bw, bh) = (
                    d["width"].as_f64().unwrap_or(0.0),
                    d["height"].as_f64().unwrap_or(0.0),
                );
                create_annotation(
                    class_id,
                    "obb",
                    json!({
                        "x": x + bw / 2.0, "y": y + bh / 2.0,
                        "width": bw, "height": bh, "rotation": 0.0,
                    }),
                )
            }),
            (Forma::Pose(k, d), n) if n == 4 + k * d => {
                let pts: Vec<_> = v[4..]
                    .chunks_exact(d)
                    .enumerate()
                    .map(|(i, c)| {
                        // Sin tercera columna, un punto en (0,0) es "sin marcar".
                        let vis = if d == 3 {
                            c[2]
                        } else if c[0] == 0.0 && c[1] == 0.0 {
                            0.0
                        } else {
                            2.0
                        };
                        let (x, y) = if vis > 0.0 {
                            ((c[0] * w).clamp(0.0, w), (c[1] * h).clamp(0.0, h))
                        } else {
                            (0.0, 0.0)
                        };
                        json!({
                            "x": x, "y": y,
                            // 2 = visible; 1 = marcado pero oculto; 0 = sin marcar.
                            "visible": vis >= 2.0,
                            "name": kpt_names
                                .get(i)
                                .cloned()
                                .unwrap_or_else(|| format!("point_{}", i)),
                        })
                    })
                    .collect();
                let mut data = json!({"points": pts, "skeletonType": skeleton_type(k)});
                if let Some(b) = caja(&v[..4]) {
                    for key in ["x", "y", "width", "height"] {
                        data[key] = b[key].clone();
                    }
                }
                Some(create_annotation(class_id, "keypoints", data))
            }
            _ => None,
        };

        match ann {
            Some(a) => annotations.push(a),
            None => malas += 1,
        }
    }

    (annotations, malas)
}

// ─── Helpers ────────────────────────────────────────────────────────────────

pub fn read_zip_text(
    archive: &mut ZipArchive<std::fs::File>,
    name: &str,
) -> Result<String, String> {
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        if file.name().eq_ignore_ascii_case(name) || file.name() == name {
            let mut content = String::new();
            file.read_to_string(&mut content)
                .map_err(|e| e.to_string())?;
            return Ok(content);
        }
    }
    Err(format!("Archivo no encontrado: {}", name))
}

pub fn read_zip_bytes(
    archive: &mut ZipArchive<std::fs::File>,
    name: &str,
) -> Result<Vec<u8>, String> {
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        if file.name() == name || file.name().eq_ignore_ascii_case(name) {
            let mut data = Vec::new();
            file.read_to_end(&mut data).map_err(|e| e.to_string())?;
            return Ok(data);
        }
    }
    Err(format!("Archivo no encontrado: {}", name))
}

pub fn list_files_in_folder(archive: &mut ZipArchive<std::fs::File>, folder: &str) -> Vec<String> {
    let prefix = format!("{}/", folder);
    let prefix_lower = prefix.to_lowercase();
    let mut files = Vec::new();

    for i in 0..archive.len() {
        if let Ok(file) = archive.by_index_raw(i) {
            let name = file.name().to_string();
            if name.to_lowercase().starts_with(&prefix_lower) && !name.ends_with('/') {
                files.push(name);
            }
        }
    }
    files
}

pub fn list_all_files(archive: &mut ZipArchive<std::fs::File>) -> Vec<String> {
    (0..archive.len())
        .filter_map(|i| archive.by_index_raw(i).ok().map(|f| f.name().to_string()))
        .filter(|n| !n.ends_with('/'))
        .collect()
}

pub fn get_image_dimensions(data: &[u8]) -> Result<(u32, u32), String> {
    let img = image::load_from_memory(data)
        .map_err(|e| format!("Error leyendo dimensiones de imagen: {}", e))?;
    Ok((img.width(), img.height()))
}

fn replace_ext(filename: &str, new_ext: &str) -> String {
    match filename.rfind('.') {
        Some(pos) => format!("{}.{}", &filename[..pos], new_ext),
        None => format!("{}.{}", filename, new_ext),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_yaml_formas_de_names() {
        let y = parse_data_yaml("names:\n  0: \"no\"\n  2: tumor # c\nnc: 3\n");
        assert_eq!(y.names, ["no", "class_1", "tumor"]);
        let y = parse_data_yaml("names: ['a', \"b c\", d]\n");
        assert_eq!(y.names, ["a", "b c", "d"]);
        let y = parse_data_yaml("names:\n  - a\n  - b\nkpt_shape: [3, 3]\n# Task: pose\n");
        assert_eq!(y.names, ["a", "b"]);
        assert_eq!(y.kpt_shape, Some((3, 3)));
        assert_eq!(y.task.as_deref(), Some("pose"));
    }

    #[test]
    fn data_yaml_de_la_app_ida_y_vuelta() {
        use crate::export::yolo_label::{yaml_str, PoseSchema};
        let schema = PoseSchema {
            names: vec!["nose".into(), "left \"eye\"".into()],
        };
        let mut lines = vec!["names:".to_string(), format!("  0: {}", yaml_str("a: b"))];
        lines.extend(schema.yaml_lines());
        let y = parse_data_yaml(&lines.join("\n"));
        assert_eq!(y.names, ["a: b"]);
        assert_eq!(y.kpt_shape, Some((2, 3)));
        assert_eq!(y.kpt_names, schema.names);
    }

    #[test]
    fn forma_no_depende_del_primer_archivo() {
        let y = DataYaml::default();
        let lineas = ["", "0 0.5 0.5 0.1 0.1", "0 0.1 0.1 0.2 0.1 0.2 0.2 0.1 0.3 0.4 0.4"];
        assert_eq!(deducir_forma(&y, lineas.iter().copied()), Forma::Poligono);
        let obb = ["0 0.1 0.1 0.2 0.1 0.2 0.2 0.1 0.2"];
        assert_eq!(deducir_forma(&y, obb.iter().copied()), Forma::Obb);
        assert_eq!(deducir_forma(&y, ["1 0.5 0.5 1 1"].iter().copied()), Forma::Caja);
    }

    #[test]
    fn caja_recortada_y_clase_validada() {
        let (anns, malas) = parse_label_file(
            "0 0.0 0.5 0.5 0.5\n7 0.5 0.5 0.1 0.1\nx y\n",
            200,
            100,
            Forma::Caja,
            2,
            &[],
        );
        assert_eq!(malas, 2);
        assert_eq!(anns.len(), 1);
        let d = &anns[0].data;
        // xc=0, w=0.5 → -50..50 → recortada a 0..50.
        assert_eq!(d["x"], 0.0);
        assert_eq!(d["width"], 50.0);
        assert_eq!(d["y"], 25.0);
        assert_eq!(d["height"], 50.0);
    }

    #[test]
    fn etiqueta_junto_a_la_imagen() {
        assert_eq!(ruta_etiqueta("images/a.jpg"), "labels/a.txt");
        assert_eq!(ruta_etiqueta("images/train/a.b.png"), "labels/train/a.b.txt");
        assert_eq!(ruta_etiqueta("ds/train/images/a.jpg"), "ds/train/labels/a.txt");
    }

    /// Lo que escribe el exportador lo tiene que leer el importador, para las
    /// cuatro formas.
    #[test]
    fn ida_y_vuelta_con_el_exportador() {
        use crate::export::yolo_label::{generar, PoseSchema, YoloTask};
        use crate::store::project_file::{AnnotationEntry, ClassDef, ImageEntry};
        use serde_json::json;

        let classes: Vec<ClassDef> = [(0, "a"), (4, "b")]
            .iter()
            .map(|(id, n)| crate::import::create_class(*id, n, None))
            .collect();
        let ann = |tipo: &str, data: serde_json::Value| -> AnnotationEntry {
            crate::import::create_annotation(4, tipo, data)
        };
        let img = |anns: Vec<AnnotationEntry>| -> ImageEntry {
            let mut i: ImageEntry = serde_json::from_value(json!({
                "id": "i", "name": "i.png", "file": "i.png", "width": 200, "height": 100,
                "uploaded": 0.0, "annotated": null, "status": "annotated", "annotations": [],
            }))
            .unwrap();
            i.annotations = anns;
            i
        };
        let cerca = |a: &serde_json::Value, b: f64| (a.as_f64().unwrap() - b).abs() < 1e-3;

        // OBB
        let image = img(vec![ann(
            "obb",
            json!({"x": 100, "y": 50, "width": 40, "height": 20, "rotation": 30}),
        )]);
        let e = generar(&image, &classes, YoloTask::Obb, None);
        let (anns, malas) = parse_label_file(&e.texto, 200, 100, Forma::Obb, 2, &[]);
        assert_eq!((anns.len(), malas), (1, 0));
        assert_eq!(anns[0].class_id, 1, "índice denso, no el id 4");
        let d = &anns[0].data;
        assert!(cerca(&d["x"], 100.0) && cerca(&d["y"], 50.0));
        assert!(cerca(&d["width"], 40.0) && cerca(&d["height"], 20.0));
        assert!(cerca(&d["rotation"], 30.0), "rotación {}", d["rotation"]);

        // Polígono
        let image = img(vec![ann(
            "polygon",
            json!({"points": [{"x": 10, "y": 10}, {"x": 60, "y": 10}, {"x": 60, "y": 40}]}),
        )]);
        let e = generar(&image, &classes, YoloTask::Segment, None);
        let (anns, _) = parse_label_file(&e.texto, 200, 100, Forma::Poligono, 2, &[]);
        assert!(cerca(&anns[0].data["points"][2]["y"], 40.0));

        // Pose
        let image = img(vec![ann(
            "keypoints",
            json!({"points": [
                {"x": 20, "y": 10, "visible": true, "name": "nose"},
                {"x": 40, "y": 30, "visible": false, "name": "left_eye"},
            ]}),
        )]);
        let schema = PoseSchema::deducir(std::slice::from_ref(&image)).unwrap();
        let e = generar(&image, &classes, YoloTask::Pose, Some(&schema));
        let (anns, malas) =
            parse_label_file(&e.texto, 200, 100, Forma::Pose(2, 3), 2, &schema.names);
        assert_eq!((anns.len(), malas), (1, 0));
        let pts = &anns[0].data["points"];
        assert!(cerca(&pts[0]["x"], 20.0) && pts[0]["visible"] == true);
        assert!(cerca(&pts[1]["y"], 30.0) && pts[1]["visible"] == false);
        assert_eq!(pts[1]["name"], "left_eye");
    }
}
