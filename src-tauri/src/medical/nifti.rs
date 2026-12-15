//! Lectura de NIfTI con extracción de cortes.
//!
//! Un NIfTI es un volumen: la unidad de anotación de Annotix es la imagen 2D
//! (`ImageEntry` no tiene eje Z, y dárselo es la etapa 9c, la más cara del
//! roadmap). Así que aquí se **extraen cortes** y cada uno entra como una imagen
//! más, con el índice del corte y el eje anotados en sus metadatos.
//!
//! Es una simplificación con consecuencias y conviene saberlas: anotar corte a
//! corte no es lo mismo que anotar un volumen, y una máscara hecha así no tiene
//! continuidad garantizada entre cortes. Para lo que la mayoría de la gente
//! entrena —modelos 2D corte a corte— es exactamente lo que hace falta.

use serde::{Deserialize, Serialize};

use super::windowing::{self, Window};

/// Por qué eje se cortó el volumen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Eje {
    /// Cortes de inferior a superior.
    Axial,
    /// De posterior a anterior.
    Coronal,
    /// De izquierda a derecha del paciente.
    Sagital,
}

impl Eje {
    pub fn como_texto(&self) -> &'static str {
        match self {
            Eje::Axial => "axial",
            Eje::Coronal => "coronal",
            Eje::Sagital => "sagital",
        }
    }
}

/// Un corte extraído de un volumen.
pub struct Corte {
    pub gray: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Qué corte es, dentro del eje elegido.
    pub index: usize,
    pub axis: Eje,
    pub window: Window,
    /// Valores originales del corte (unidades del volumen), para la copia de
    /// 16 bits que permite volver a ventanear.
    pub values: Vec<f64>,
    /// Espaciado en el plano `[fila, columna]`, en milímetros.
    pub spacing: Option<[f64; 2]>,
}

/// Metadatos del volumen que acompañan a cada corte.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NiftiMeta {
    /// Dimensiones del volumen `[x, y, z]`.
    pub dims: Vec<usize>,
    /// Tamaño de vóxel en milímetros a lo largo de R, A y S.
    pub voxel_size: Option<Vec<f32>>,
    pub value_range: (f64, f64),
    pub axis: String,
    pub n_slices: usize,
    /// Lo que quien importa tiene que saber (orientación desconocida, 4D…).
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Índices de los cortes que vale la pena extraer.
///
/// Los cortes del principio y del final de un volumen suelen ser aire: entran al
/// corpus como imágenes negras que el entrenamiento cuenta como fondo puro y que
/// nadie va a anotar. Se descartan los que no tienen señal, y se dice cuántos.
pub fn cortes_con_senal(por_corte: &[Vec<f64>], umbral_fraccion: f64) -> Vec<usize> {
    if por_corte.is_empty() {
        return Vec::new();
    }
    // El rango global decide qué cuenta como señal: un umbral por corte haría que
    // un corte de puro aire con ruido pareciera tener contenido.
    let (min, max) = por_corte
        .iter()
        .flatten()
        .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    // Sin contraste no hay señal que buscar: un volumen plano no tiene cortes
    // con contenido, y un umbral relativo sobre un rango nulo daría cualquier cosa.
    if max <= min {
        return Vec::new();
    }
    let corte_de_senal = min + (max - min) * 0.1;

    por_corte
        .iter()
        .enumerate()
        .filter(|(_, vals)| {
            let con_senal = vals.iter().filter(|v| **v > corte_de_senal).count();
            !vals.is_empty() && (con_senal as f64 / vals.len() as f64) >= umbral_fraccion
        })
        .map(|(i, _)| i)
        .collect()
}

/// Orientación de un volumen: para cada eje del mundo (R, A, S), qué eje del
/// vóxel lo recorre, si crece en el mismo sentido y cuánto mide el vóxel ahí.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Orientacion {
    /// `eje[k]`: eje del vóxel que corresponde a R (k=0), A (k=1), S (k=2).
    pub eje: [usize; 3],
    /// `positivo[k]`: el índice crece hacia R/A/S (si no, hacia L/P/I).
    pub positivo: [bool; 3],
    /// Tamaño del vóxel a lo largo de R, A y S.
    pub paso: [f64; 3],
}

impl Orientacion {
    /// Sin información: se toma el volumen como si ya estuviera en RAS.
    fn identidad(pixdim: [f64; 3]) -> Self {
        Orientacion {
            eje: [0, 1, 2],
            positivo: [true; 3],
            paso: pixdim,
        }
    }
}

/// Deduce la orientación de la parte 3×3 de la matriz vóxel→mundo (RAS+).
///
/// `m[fila_mundo][columna_voxel]`. Se elige la permutación de ejes que mejor
/// alinea cada eje del vóxel con uno del mundo (un volumen oblicuo se asigna al
/// eje más cercano, como hacen los visores).
pub fn orientacion_de(m: [[f64; 3]; 3]) -> Option<Orientacion> {
    let norma = |j: usize| (m[0][j].powi(2) + m[1][j].powi(2) + m[2][j].powi(2)).sqrt();
    let normas = [norma(0), norma(1), norma(2)];
    if normas.iter().any(|n| !n.is_finite() || *n <= 1e-9) {
        return None;
    }
    const PERMS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    // perm[k] = eje del vóxel asignado al eje k del mundo.
    let mejor = PERMS.iter().max_by(|p, q| {
        let nota = |perm: &[usize; 3]| -> f64 {
            (0..3).map(|k| (m[k][perm[k]] / normas[perm[k]]).abs()).sum()
        };
        nota(p).total_cmp(&nota(q))
    })?;
    Some(Orientacion {
        eje: *mejor,
        positivo: [
            m[0][mejor[0]] >= 0.0,
            m[1][mejor[1]] >= 0.0,
            m[2][mejor[2]] >= 0.0,
        ],
        paso: [normas[mejor[0]], normas[mejor[1]], normas[mejor[2]]],
    })
}

/// Matriz 3×3 vóxel→mundo a partir del cuaternión del qform.
fn matriz_de_qform(b: f64, c: f64, d: f64, pixdim: [f64; 3], qfac: f64) -> [[f64; 3]; 3] {
    let a = (1.0 - (b * b + c * c + d * d)).max(0.0).sqrt();
    let r = [
        [
            a * a + b * b - c * c - d * d,
            2.0 * (b * c - a * d),
            2.0 * (b * d + a * c),
        ],
        [
            2.0 * (b * c + a * d),
            a * a + c * c - b * b - d * d,
            2.0 * (c * d - a * b),
        ],
        [
            2.0 * (b * d - a * c),
            2.0 * (c * d + a * b),
            a * a + d * d - b * b - c * c,
        ],
    ];
    let escala = [pixdim[0], pixdim[1], pixdim[2] * qfac];
    let mut m = [[0.0; 3]; 3];
    for (i, fila) in r.iter().enumerate() {
        for j in 0..3 {
            m[i][j] = fila[j] * escala[j];
        }
    }
    m
}

/// Lee un NIfTI y devuelve sus cortes ya ventaneados.
///
/// La ventana se calcula **sobre el volumen entero**, no corte a corte: si cada
/// corte tuviera la suya, el mismo tejido saldría con grises distintos según el
/// corte y las anotaciones dejarían de ser comparables entre sí.
///
/// Los cortes se entregan en **convención radiológica**, sea cual sea el orden
/// en que el archivo guarda los vóxeles: en axial y coronal la derecha del
/// paciente queda a la izquierda de la imagen; arriba es anterior (axial) o
/// superior (coronal y sagital); en sagital, anterior queda a la izquierda. Sin
/// esto un volumen LAS salía espejado respecto de uno RAS —lateralidad
/// invertida— y casi todos salían cabeza abajo.
pub fn leer(
    ruta: &std::path::Path,
    eje: Eje,
    umbral_senal: f64,
) -> Result<(Vec<Corte>, NiftiMeta, usize), String> {
    use nifti::{IntoNdArray, NiftiObject, ReaderOptions};

    let objeto = ReaderOptions::new()
        .read_file(ruta)
        .map_err(|e| format!("No es un NIfTI legible: {}", e))?;

    let cabecera = objeto.header().clone();
    let mut avisos: Vec<String> = Vec::new();

    // Unidad espacial → milímetros (xyzt_units: 1 = m, 2 = mm, 3 = µm).
    let a_mm = match cabecera.xyzt_units & 0x07 {
        1 => 1000.0,
        3 => 0.001,
        _ => 1.0,
    };
    let pixdim = [
        cabecera.pixdim[1].abs() as f64,
        cabecera.pixdim[2].abs() as f64,
        cabecera.pixdim[3].abs() as f64,
    ];

    let orientacion = if cabecera.sform_code > 0 {
        let (x, y, z) = (cabecera.srow_x, cabecera.srow_y, cabecera.srow_z);
        orientacion_de([
            [x[0] as f64, x[1] as f64, x[2] as f64],
            [y[0] as f64, y[1] as f64, y[2] as f64],
            [z[0] as f64, z[1] as f64, z[2] as f64],
        ])
    } else if cabecera.qform_code > 0 {
        let qfac = if cabecera.pixdim[0] < 0.0 { -1.0 } else { 1.0 };
        orientacion_de(matriz_de_qform(
            cabecera.quatern_b as f64,
            cabecera.quatern_c as f64,
            cabecera.quatern_d as f64,
            pixdim,
            qfac,
        ))
    } else {
        None
    };
    let orientacion = orientacion.unwrap_or_else(|| {
        avisos.push(
            "El archivo no declara su orientación (ni sform ni qform): los cortes se \
             muestran tal como están guardados y la izquierda/derecha no está garantizada."
                .to_string(),
        );
        Orientacion::identidad(pixdim)
    });

    let volumen = objeto
        .into_volume()
        .into_ndarray::<f64>()
        .map_err(|e| format!("No se pudo leer el volumen: {}", e))?;

    // Un 4D (fMRI, DWI) se indexaba con tres índices y abortaba. Se toma el
    // primer volumen y se dice.
    if volumen.ndim() > 3 {
        avisos.push(format!(
            "El archivo tiene {} dimensiones: sólo se importa el primer volumen.",
            volumen.ndim()
        ));
    }
    let dimensiones = volumen.ndim();

    let forma: Vec<usize> = volumen.shape().to_vec();
    if forma.len() < 3 {
        return Err(format!(
            "El volumen tiene {} dimensiones: se esperaban al menos 3",
            forma.len()
        ));
    }

    // Tamaño a lo largo de R, A y S.
    let o = orientacion;
    let nras = [forma[o.eje[0]], forma[o.eje[1]], forma[o.eje[2]]];
    // Índice canónico (crece hacia R/A/S) → índice del archivo.
    let lee = |r: usize, a: usize, s_: usize| -> f64 {
        let can = [r, a, s_];
        // Las dimensiones a partir de la cuarta se quedan en 0.
        let mut idx = vec![0usize; dimensiones];
        for k in 0..3 {
            idx[o.eje[k]] = if o.positivo[k] {
                can[k]
            } else {
                nras[k] - 1 - can[k]
            };
        }
        volumen[&idx[..]]
    };

    const R: usize = 0;
    const A: usize = 1;
    const S: usize = 2;
    // (eje que se recorre, eje de las columnas, eje de las filas)
    let (k_corte, k_col, k_fila) = match eje {
        Eje::Axial => (S, R, A),
        Eje::Coronal => (A, R, S),
        Eje::Sagital => (R, A, S),
    };
    let (n, ancho, alto) = (nras[k_corte], nras[k_col], nras[k_fila]);

    // Valores por corte. Columnas y filas van al revés que el índice canónico:
    // la columna 0 es la más a la derecha del paciente (o la más anterior en
    // sagital) y la fila 0 la más anterior/superior.
    let mut por_corte: Vec<Vec<f64>> = Vec::with_capacity(n);
    for i in 0..n {
        let mut vals = Vec::with_capacity(ancho * alto);
        for fila in 0..alto {
            for col in 0..ancho {
                let mut can = [0usize; 3];
                can[k_corte] = i;
                can[k_col] = ancho - 1 - col;
                can[k_fila] = alto - 1 - fila;
                vals.push(lee(can[R], can[A], can[S]));
            }
        }
        por_corte.push(vals);
    }

    let todos: Vec<f64> = por_corte.iter().flatten().copied().collect();
    let window = windowing::ventana_automatica(&todos);
    let rango = todos
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    drop(todos);

    let elegidos = cortes_con_senal(&por_corte, umbral_senal);
    let descartados = n - elegidos.len();

    // Espaciado en el plano del corte, `[fila, columna]` en mm: lo mismo que
    // significa `PixelSpacing` en DICOM.
    let spacing = [o.paso[k_fila] * a_mm, o.paso[k_col] * a_mm];
    let spacing = (spacing[0] > 0.0 && spacing[1] > 0.0).then_some(spacing);

    let cortes = elegidos
        .into_iter()
        .map(|i| {
            let values = std::mem::take(&mut por_corte[i]);
            Corte {
                gray: windowing::aplicar(&values, window),
                values,
                width: ancho as u32,
                height: alto as u32,
                index: i,
                axis: eje,
                window,
                spacing,
            }
        })
        .collect();

    let meta = NiftiMeta {
        dims: forma[..3].to_vec(),
        voxel_size: Some(vec![
            (o.paso[R] * a_mm) as f32,
            (o.paso[A] * a_mm) as f32,
            (o.paso[S] * a_mm) as f32,
        ]),
        value_range: rango,
        axis: eje.como_texto().to_string(),
        n_slices: n,
        warnings: avisos,
    };

    Ok((cortes, meta, descartados))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los cortes de puro aire no entran: serían imágenes negras que el
    /// entrenamiento cuenta como fondo puro y que nadie va a anotar.
    #[test]
    fn los_cortes_vacios_se_descartan() {
        let vacio = vec![0.0; 100];
        let lleno = vec![100.0; 100];
        let volumen = vec![vacio.clone(), lleno.clone(), vacio.clone(), lleno];

        let con_senal = cortes_con_senal(&volumen, 0.05);
        assert_eq!(con_senal, vec![1, 3]);
    }

    /// Un volumen sin contraste ninguno no tiene cortes con señal, y no puede
    /// devolver todos como si los tuviera.
    #[test]
    fn un_volumen_plano_no_tiene_cortes_con_senal() {
        let volumen = vec![vec![7.0; 50], vec![7.0; 50]];
        assert!(cortes_con_senal(&volumen, 0.05).is_empty());
    }

    /// Un corte con una mancha pequeña sí tiene señal: el umbral es sobre la
    /// fracción de píxeles, y una lesión pequeña no puede quedar fuera del corpus.
    #[test]
    fn una_mancha_pequena_cuenta_como_senal() {
        let mut corte = vec![0.0; 1000];
        for v in corte.iter_mut().take(60) {
            *v = 500.0;
        }
        let volumen = vec![corte, vec![0.0; 1000]];

        assert_eq!(cortes_con_senal(&volumen, 0.05), vec![0]);
    }

    /// Un volumen RAS y el mismo guardado como LAS tienen que dar la misma
    /// orientación anatómica: sólo cambia cómo se recorre el archivo.
    #[test]
    fn la_orientacion_distingue_ras_de_las() {
        let ras = orientacion_de([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]).unwrap();
        assert_eq!(ras.eje, [0, 1, 2]);
        assert_eq!(ras.positivo, [true, true, true]);

        let las = orientacion_de([[-2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 3.0]]).unwrap();
        assert_eq!(las.eje, [0, 1, 2]);
        assert_eq!(las.positivo, [false, true, true]);
        assert_eq!(las.paso, [2.0, 1.0, 3.0]);
    }

    /// Ejes permutados (vóxel x = S, y = R, z = A) y ligeramente oblicuos.
    #[test]
    fn la_orientacion_resuelve_ejes_permutados() {
        let o = orientacion_de([[0.05, 1.0, 0.0], [0.0, 0.05, -1.0], [1.0, 0.0, 0.05]]).unwrap();
        assert_eq!(o.eje, [1, 2, 0]);
        assert_eq!(o.positivo, [true, false, true]);
    }

    #[test]
    fn una_matriz_degenerada_no_da_orientacion() {
        assert!(orientacion_de([[0.0; 3]; 3]).is_none());
    }

    /// El cuaternión nulo es la identidad; qfac negativo invierte el tercer eje.
    #[test]
    fn el_qform_se_convierte_a_matriz() {
        let m = matriz_de_qform(0.0, 0.0, 0.0, [1.0, 2.0, 3.0], -1.0);
        let o = orientacion_de(m).unwrap();
        assert_eq!(o.eje, [0, 1, 2]);
        assert_eq!(o.positivo, [true, true, false]);
        assert_eq!(o.paso, [1.0, 2.0, 3.0]);
    }
}
