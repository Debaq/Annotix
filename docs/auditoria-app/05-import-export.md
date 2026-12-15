# Auditoría 05: importación, exportación y aumentación

Rutas relativas a `/home/nick/Escritorio/Proyectos/Annotix/`. Todo es lectura de código, no se ejecutó nada.
Nota sobre `docs/plan-augmentacion.md`: el diseño (repartir antes de aumentar, aumentar solo train, semillas por mezcla FNV) está bien implementado en `augment/plan.rs` y `training/dataset.rs`. No encontré un problema documentado que siga abierto, salvo lo señalado en los hallazgos 13, 14 y 16.

## ALTA

1. **Exportar YOLO segmentación no escribe ningún polígono**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/yolo.rs:57,163-203`.
   - `include_segmentation` se recibe como `_include_segmentation` y se ignora. `generate_label` solo trata `bbox` y `obb`, así que un proyecto `instance-segmentation` exportado como `yolo-segmentation` produce un `.txt` vacío por imagen. Esas imágenes se leen como "fondo" al entrenar. El formato `yolo-segmentation` es el único YOLO que `src/features/export/utils/formatMapping.ts:151` ofrece para segmentación.
   - Arreglo: escribir `cls x1 y1 x2 y2 ...` normalizado y recortado a [0,1] para `polygon`. Si no se soporta un tipo, fallar con error en vez de emitir etiquetas vacías.

2. **YOLO para proyectos de keypoints y OBB pierde los datos y exporta etiquetas vacías o incorrectas**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/yolo.rs:163-203`, `src/features/export/utils/formatMapping.ts:156-163`.
   - Para `keypoints` el único formato YOLO ofrecido es `yolo-detection`, y `generate_label` ignora `keypoints`. Salen `.txt` vacíos, pero `data.yaml` declara `kpt_shape: [17,3]` con nombres COCO-17 fijos aunque el proyecto use otro esqueleto.
   - Un OBB se convierte en caja eje-alineada (envolvente), así que pierde la orientación y engorda. No existe un formato `yolo-obb`.
   - Arreglo: escribir `cls xc yc w h x1 y1 v1 ...` para keypoints, con `kpt_shape` calculado del proyecto. Escribir 4 esquinas normalizadas para OBB. Si no se implementa, bloquear el formato en la UI.

3. **Exportar a COCO y reimportar corre los ids de clase en 1 y la clase 0 se pierde**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/coco.rs:60-64,133` frente a `src-tauri/src/import/coco.rs:35,105`.
   - El exportador escribe `category_id = cls.id`, y los ids de Annotix son 0-based (`store/projects.rs:443`). El importador resta 1 a todo, suponiendo ids COCO 1-based. La clase 0 queda con id -1 y todas las demás quedan desplazadas. Al volver a exportar, las anotaciones con clase -1 se descartan por el filtro de `export/mod.rs:417`. Además, COCO estándar reserva el 0 en muchas herramientas.
   - Arreglo: exportar `id = índice+1` (o id+1) y mapear por id real al importar, con un diccionario `cat_id → ClassDef`. No restar 1 a ciegas.

4. **Máscaras U-Net: el valor de la clase 0 coincide con el fondo y los valores escalados se pisan o saturan**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/unet_masks.rs:185-196,36-41`.
   - `valor = round(class_id * 255/n)`. Con ids 0-based la clase 0 vale 0, igual que `0: background`, así que desaparece. Con ids no contiguos (clases borradas) el valor puede pasar de 255 y saturar con otra clase. Los valores 51, 102, etc. no sirven como índices para `smp`, que espera 0..N-1.
   - Arreglo: usar `índice_en_project.classes + 1` (0 = fondo) y escribir ese mismo mapeo en `classes.txt`. Los valores crudos van como índice, sin escalar.

5. **Máscaras U-Net: solapamiento sin criterio y máscaras de otro tamaño se recortan en silencio**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/unet_masks.rs:68-97,115-126,153`.
   - Gana la última anotación en el orden del vector, sin prioridad por clase ni por área, y la clase pisada pierde píxeles sin aviso. Una máscara con tamaño distinto a la imagen se copia en `min(w,h)` en la esquina, sin reescalar. `partial_cmp(...).unwrap()` entra en pánico si un punto del polígono es NaN. Además, una imagen con solo cajas no genera archivo de máscara, así que `masks/` y `images/` quedan con distinto número de elementos.
   - Arreglo: definir un orden determinista (por ejemplo, la clase de mayor índice encima, o la de menor área), validar el tamaño y escribir una máscara vacía para las imágenes sin máscara. Usar `total_cmp`.

6. **Importar máscaras U-Net trata cualquier PNG en gris como una máscara que cubre toda la imagen y colapsa las clases**
   - Gravedad: alta. Certeza: confirmado (por lectura). `src-tauri/src/import/unet_masks.rs:22-25,52-67`, y el export que lee alfa en `export/unet_masks.rs:117`.
   - La máscara del dataset (grises 0..N, sin alfa) se guarda tal cual como `base64png` de una sola clase `object` (id 1). Las máscaras de Annotix son PNG con alfa, un PNG por clase. El PNG gris es opaco en todos sus píxeles, así que al exportar `alpha>128` marca la imagen entera como clase 1. Las clases del dataset real se pierden, y `detect_unet` fija `class_count: Some(2)`.
   - Arreglo: leer los valores únicos de cada máscara, crear una clase por valor (usando `classes.txt` si existe) y generar un PNG con alfa por clase.

7. **Importar YOLO usa el índice de línea de `classes.txt`, pero el exportador escribe `class_id` real y `data.yaml` con ids reales**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/yolo.rs:63-67,111-114,127-135` frente a `src-tauri/src/import/yolo.rs:15-24`.
   - Si hay ids no contiguos (clases borradas), el `.txt` lleva `class_id` real (por ejemplo 0,2,5), `classes.txt` tiene una línea por clase y `data.yaml` declara `nc = len` con claves 0,2,5. Ultralytics exige ids en `0..nc-1`, así que el dataset exportado no se puede entrenar y los ids se cruzan al reimportar. El importador tampoco valida que `class_id < número de clases`.
   - Arreglo: remapear a índice denso en `project.classes` al exportar (etiqueta, `classes.txt` y `data.yaml`). Al importar, descartar con aviso las clases fuera de rango.

8. **Imágenes marcadas como fondo (`is_background`) se omiten en toda la exportación, y las que solo tienen tipos no exportables salen como fondo falso**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/mod.rs:411-422`, `export/yolo.rs:163`, `export/pascal_voc.rs:50-56`, `training/dataset.rs:75`.
   - `export_dataset` filtra `!img.annotations.is_empty()` y no mira `is_background`, mientras el entrenamiento sí incluye los fondos (`training/dataset.rs:75`, `training_commands.rs:620`). El dataset exportado y el de entrenamiento difieren y se pierden los negativos duros.
   - En sentido contrario, una imagen cuyas anotaciones son de un tipo que el formato no escribe (polígono o máscara en YOLO detección o Pascal VOC; keypoints en YOLO) pasa el filtro y se escribe con etiqueta vacía. Eso es un falso negativo en el dataset.
   - Arreglo: incluir `is_background` con etiqueta vacía de forma explícita. Filtrar por "tiene al menos una anotación escribible en este formato" y avisar de cuántas se omiten.

9. **Exportación parcial o truncada queda en disco como si hubiera terminado, y un fallo de validación destruye un export anterior**
   - Gravedad: alta. Certeza: confirmado. `src-tauri/src/export/mod.rs:311-313` y todo el resto del archivo.
   - `File::create(output_path)` trunca el destino antes de validar (por ejemplo "No hay imágenes anotadas" o "No hay audios transcritos"). Si luego falla cualquier `?` (imagen ilegible, WebP que no se transcodifica, duplicado en zip), el ZIP sin `finish()` queda en la ruta elegida sin avisar. En la UI solo sale `alert('Export failed')`.
   - Arreglo: escribir a `output_path.tmp`, hacer `finish()` y `rename` al final. Borrar el temporal si falla. Validar antes de crear. Mostrar el mensaje de error real.

## MEDIA

10. **Nombres de imagen duplicados rompen la exportación o se pisan**
    - Gravedad: media. Certeza: confirmado por lectura (el comportamiento exacto del `zip` ante duplicados es sospecha). `src-tauri/src/export/mod.rs:274-282`, `export/yolo.rs:90-95`, `import/*.rs`.
    - `ImageEntry.name` puede repetirse (el disco usa uuid, y `upload_image_bytes` guarda `file_name` sin deduplicar). Todos los exportadores usan `image.name` como nombre de archivo y de etiqueta. Con duplicados, `zip.start_file` falla por nombre repetido y aborta toda la exportación, lo que combina con el 9. En los CSV (`import/csv_import.rs:60`), las filas de dos imágenes con igual nombre se fusionan. En el importador `folders-by-class`, el nombre guardado es `carpeta/nombre`, con barra, y vuelve a salir con ese nombre.
    - Arreglo: deduplicar nombres al exportar (`nombre_<n>` o prefijo con el id) y sanear `/` en los nombres.

11. **Importar COCO tira anotaciones en silencio y no valida nada**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/import/coco.rs:55-70,122-175`.
    - Solo se toma el primer polígono de `segmentation` (las instancias con varias partes pierden el resto). No se leen las máscaras RLE ni `iscrowd`. Las imágenes cuyo archivo no está en `images/` se saltan sin aviso. Se espera `images/{file_name}` literal, así que los COCO con subcarpeta (`train2017/...`) no encuentran nada. No se recorta a la imagen. Los keypoints llevan nombres genéricos `keypoint_i`, y `v=1` (etiquetado pero oculto) se importa como visible.
    - Arreglo: contar y avisar de lo descartado, buscar por nombre base, soportar polígonos múltiples y mapear `v` 0/1/2.

12. **Importar CSV descarta en silencio keypoints y landmarks, y divide por comas sin respetar comillas**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/import/csv_import.rs:46-62,89-151`, `export/csv_export.rs:45,117,250`, `import/format_detector.rs:236-251`.
    - `parse_annotation` devuelve `None` para `keypoints` y `landmarks`, pero el detector los anuncia como formatos válidos. El usuario recibe un proyecto con imágenes sin anotaciones. El exportador escribe nombres y clases sin escapar, pero el importador usa `split(',')`, así que un nombre con coma desalinea las columnas y descarta filas. Las clases se numeran por orden de línea ignorando la columna `id`, y las cajas se leen con la clase por nombre. La clasificación multietiqueta `a;b` no se reconoce y se descarta. Las imágenes salen en orden aleatorio (HashMap).
    - Arreglo: implementar la lectura de keypoints y landmarks o quitar esos formatos del detector, usar el crate `csv` en lectura y escritura, y usar `csv_field`, que ya existe en `export/timeseries_export.rs`.

13. **Autodetección frágil con carpetas raíz y con YOLO estándar**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/import/format_detector.rs:11-14,87-100,150-153,282-297`.
    - Todas las comprobaciones exigen `classes.txt`, `images/`, `labels/` o `Annotations/` en la raíz del zip. Un zip con una carpeta contenedora (`dataset/...`, muy habitual) no se detecta, o cae en `folders-by-class` con clases basura. Un YOLO de ultralytics (sin `classes.txt`, con `data.yaml` y `images/train`) tampoco se detecta. `detect_yolo` decide segmentación o detección mirando solo el primer `.txt`, y si es un fondo vacío concluye detección aunque el resto sean polígonos. `import/yolo.rs` ignora `data.yaml` y todo lo que no sea `labels/{nombre}.txt`.
    - Arreglo: normalizar quitando el prefijo común, leer `names` de `data.yaml`, soportar `images/train|val`, y decidir segmentación mirando varias líneas no vacías.

14. **Importar YOLO: cajas fuera de [0,1] sin recortar, OBB y keypoints mal interpretados, y una imagen corrupta aborta la importación**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/import/yolo.rs:44,66-120`, `import/pascal_voc.rs:41`, `import/unet_masks.rs:44`.
    - La caja solo se limita por la izquierda y por arriba (`.max(0.0)`), pero el ancho no se reduce, y nada la recorta por la derecha y abajo. Las líneas con más de 5 campos en modo detección (OBB con 8 coordenadas, keypoints) se leen como caja con los primeros 4 números, dando cajas absurdas. En modo segmentación una línea de 5 campos se importa como caja y las demás como polígono. `get_image_dimensions(...)?` aborta todo el import por una sola imagen ilegible, mientras `folders_by_class` y `csv_import` solo la saltan. Tampoco se valida que `class_id` exista.
    - Arreglo: recortar todo a la imagen, detectar el formato por número de campos por línea, y tratar las imágenes corruptas como un aviso acumulado.

15. **Importar Pascal VOC: ids de clase en orden de aparición, entidades XML sin deshacer, y coordenadas vacías se vuelven 0**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/import/pascal_voc.rs:25-30,58-110,117-140`, frente a `export/pascal_voc.rs:50-53`.
    - Las clases se numeran según aparecen, así que los ids y el orden cambian respecto al proyecto original. `escape_xml` se aplica al exportar pero no hay `unescape` al importar, y `Tom &amp; Jerry` queda tal cual. Un `bndbox` sin `xmin` produce una caja 0..0 en vez de descartarse. No se comprueba que `xmax>xmin`. Las imágenes sin XML se importan sin anotaciones, sin aviso. No se lee `<size>`, y se usa el tamaño del decodificador. El parseo por búsqueda de cadenas (`<name>` dentro del `<object>`) se confunde con `<name>` anidados o con atributos en las etiquetas.
    - Arreglo: usar `quick-xml` (ya es dependencia), que debería manejar `<` y `&`. Descartar cajas degeneradas, avisar de imágenes sin XML y deshacer las entidades.

16. **Fusión de proyectos: pierde todo salvo imágenes y anotaciones básicas, y descarta clases no mapeadas en silencio**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/import/merge.rs:268-345`, `import/tix.rs:295-318`.
    - `merge` reconstruye cada proyecto desde `annotations.json`: se pierden vídeos y tracks, audio, series temporales, entrenamientos, `subject_id`, datos médicos, estado, `is_background`, predicciones y la procedencia de cada anotación (`parse_tix_annotation` no lee `metadata`, así que `origin`, `model_id`, `review` y `created_at` se pisan por `import`). Esto contradice el comentario de `export/tix.rs:57`, que dice que el formato es el único que conserva la procedencia. La merge sí funciona con tipos `images` pero no avisa de que descarta el resto.
    - Una clase de origen sin entrada en `mappings` se descarta junto con sus anotaciones, y solo hay un `log::warn!`. Las imágenes ilegibles se saltan sin aviso, y el prefijo `proyecto__` se repite si el resultado se vuelve a fusionar.
    - Arreglo: en `analyze` rechazar o avisar de proyectos con vídeo/audio/series, devolver `dropped_annotations` al usuario, rellenar mapeos por defecto por nombre y leer `metadata` al importar.

17. **Importaciones que fallan a la mitad dejan un proyecto parcial o un directorio huérfano, y todo el dataset se carga en memoria**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/import/mod.rs:194-225`, `import/tix.rs:25-60`, `import/merge.rs:290`.
    - `create_project` se llama antes de guardar las imágenes. Si `upload_image_bytes` falla en la imagen N, el proyecto con N-1 imágenes queda registrado sin marca de incompleto. En `restore_full_project`, un error de extracción a medias deja el directorio con un uuid sin limpiar (solo se limpia si falta `project.json` o falla `read_project`). Además, cada importador acumula `Vec<u8>` con todas las imágenes del dataset (`ImportData.images`) antes de guardar, lo que con un COCO de varios GB agota la memoria. En `import_dataset` y `export_dataset` las funciones `async` ejecutan trabajo bloqueante en el runtime (a diferencia de `analyze_tix_projects`, que usa `spawn_blocking`).
    - Arreglo: procesar en streaming (leer y guardar una imagen a la vez), borrar el proyecto o directorio en caso de error y usar `spawn_blocking`.

18. **Exportar COCO: tipos sin soporte generan datasets vacíos, y los keypoints pierden información**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/export/coco.rs:121-232`, `formatMapping.ts:140-168`.
    - Para `mask` y `landmarks`, la UI ofrece `coco`, pero `convert_annotation` devuelve `None` para ambos y el JSON queda con 0 anotaciones. Los keypoints se exportan con visibilidad 2 o 0 (nunca 1), usan la lista COCO-17 como `keypoints` de la categoría aunque el esqueleto tenga otra cantidad de puntos, y el bbox se calcula solo con los visibles. Los keypoints ocultos mantienen sus coordenadas. La caja del OBB sale como envolvente sin dejar rastro del ángulo. `iscrowd` siempre 0.
    - Arreglo: no ofrecer COCO para mask y landmarks, o convertir la máscara a RLE o polígono. Derivar nombres y esqueleto del proyecto.

19. **Exportación sin partición train/val/test: `data.yaml` apunta val a las mismas imágenes que train**
    - Gravedad: media. Certeza: confirmado. `src-tauri/src/export/yolo.rs:108-109`.
    - `train: images` y `val: images` apuntan a la misma carpeta, así que cualquier entrenamiento externo con este YOLO mide sobre datos de entrenamiento. Ningún exportador (COCO, VOC, CSV, carpetas) separa por `subject_id` ni por vídeo, aunque el entrenamiento interno sí lo hace (`training/dataset.rs`). Un usuario que exporta para entrenar fuera saca un dataset con fuga garantizada (frames de un mismo vídeo y sujeto repetidos) y sin advertirlo.
    - Arreglo: reutilizar `split_plan` de `training/dataset.rs` (mismo reparto, con agrupación por sujeto y vídeo) y escribir `images/train|val|test` o listas de archivos, o avisar claramente de que no hay partición.

## BAJA

20. **Exportar a carpetas por clase: imágenes multietiqueta se copian a varias carpetas**
    - Gravedad: baja. Certeza: confirmado. `src-tauri/src/export/folders_by_class.rs:28-45,80-86`.
    - Una imagen con dos clases va a dos carpetas, con sufijo en el nombre. Al reimportar son dos imágenes distintas con una sola clase cada una, y es una fuga potencial entre train y val si el consumidor reparte por carpeta. El orden de las clases viene de un `HashSet` (no determinista). Dos clases cuyos nombres sanean al mismo texto (`A b` y `a_b`) comparten carpeta y sus nombres se pisan. La rama `unlabeled` nunca se ejecuta por el filtro previo.
    - Arreglo: ordenar las clases, desambiguar carpetas saneadas y avisar de las imágenes multietiqueta (o usar el CSV).

21. **Exportar CSV de detección: sin escapado, redondeo de cajas y filas de fondo**
    - Gravedad: baja. Certeza: confirmado. `src-tauri/src/export/csv_export.rs:49-60,70-100`.
    - Nombres de archivo y de clase con comas o comillas rompen las columnas (el `classes.csv` igual). Las coordenadas se redondean a enteros (`xmin.round() as i64`), incluidas las cajas fuera de imagen y las negativas, sin recortar. Los OBB se convierten a envolvente sin avisar. Pascal VOC hace lo mismo y además fija `depth=3` y `difficult=0`.
    - Arreglo: usar escritor CSV, recortar a la imagen y documentar la pérdida del OBB.

22. **EXIF: las dimensiones se leen sin orientación en todos los importadores**
    - Gravedad: baja. Certeza: sospecha. `src-tauri/src/import/yolo.rs:182-185`, `store/images.rs:638-654`.
    - `image::load_from_memory` ignora la etiqueta de orientación EXIF. Si el visor (navegador) la aplica y la imagen guardada es JPEG con orientación distinta de 1, el ancho y alto guardados no coinciden con los que se ven, y las cajas normalizadas de YOLO se multiplican por el tamaño incorrecto. No lo confirmé porque no seguí cómo el front carga la imagen.
    - Arreglo: aplicar la orientación al importar (reescribir la imagen) o comprobar que visor y backend usan la misma regla.

23. **Aumentación: nombres de variante colisionan cuando dos imágenes comparten `name`**
    - Gravedad: baja. Certeza: confirmado por lectura. `src-tauri/src/augment/plan.rs:560-566,580-587`.
    - La variante se nombra `{tronco(base.name)}__aug{n}.png` y se escribe en `destino.join(nombre)`. Para imágenes sin teselado, `base.name` es el nombre visible, que puede repetirse (hallazgo 10) o contener `/` (importadas desde carpetas por clase, lo que da un error de directorio inexistente). La segunda variante sobreescribe el PNG de la primera, y ambas entradas apuntan al mismo archivo con anotaciones distintas. Las teselas usan `file`, que lleva uuid, así que no tienen el problema.
    - Arreglo: nombrar con el `id` de la imagen (`{id}__aug{n}.png`) y sanear separadores.

24. **Aumentación: borrado aleatorio y anotaciones por debajo de `min_visibility` dejan objetos sin etiqueta**
    - Gravedad: baja. Certeza: confirmado. `src-tauri/src/augment/plan.rs:517-531`, `augment/transforms.rs:434-465`, `augment/geometry.rs:677-683`.
    - Cuando una anotación se descarta por `min_visibility` (0,3) pero la variante se conserva porque quedan otras, el objeto sigue visible en parte de la imagen sin etiqueta, un falso negativo de entrenamiento. `RandomErasing` respeta la oclusión solo de las cajas con envolvente: una anotación `mask` no tiene envolvente en `envolvente_anotacion`, así que el borrado puede taparla entera sin que se note. Con zoom <1 la imagen se rellena replicando el borde pero las máscaras con transparente (inconsistencia menor). En el teselado, la caja de la tesela es fraccionaria pero el recorte de píxeles se redondea (`tiling.rs:recortar_imagen`), con un desfase de hasta medio píxel entre imagen y anotaciones.
    - Arreglo: poner a cero (o rellenar) la zona de los objetos descartados, o descartar la variante si se pierde alguno por encima de un umbral. Incluir la envolvente de las máscaras en `cajas`. Redondear el origen de la tesela antes de trasladar.

25. **Series temporales: etiqueta por punto toma la primera anotación que coincide**
    - Gravedad: baja. Certeza: sospecha. `src-tauri/src/export/timeseries_export.rs:60-85`.
    - Una anotación `classification` (que coincide siempre) o un rango anterior en la lista oculta cualquier otra etiqueta posterior de un punto. La igualdad de marcas de tiempo usa `< f64::EPSILON` (no tolera ruido de coma flotante). Las series cuyos datos no se pueden leer (`read_series_data` devuelve `None`) se omiten sin aviso.
    - Arreglo: definir prioridad entre tipos, usar tolerancia relativa y avisar de las series omitidas.

## Partes del área que NO revisé

- `src-tauri/src/export/preview_rasterized.rs` (306 líneas), no leído.
- `src-tauri/src/export/audio_export.rs`: leído, pero sin verificar contra el modelo `AudioEntry` ni contra los formatos esperados por HuggingFace/LJSpeech. LJSpeech no escapa `|` ni saltos de línea en la transcripción.
- `src-tauri/src/export/timeseries_export.rs`: solo las primeras 120 líneas, no el resto de la generación de CSV/JSON.
- `src-tauri/src/augment/*/tests.rs` y los tests de `transforms.rs`: no los leí, solo el código de producción. Los filtros fotométricos (`aplicar_fotometrica`, HSV, motion blur) se leyeron por encima, sin verificar la matemática en detalle.
- Verificación numérica de `ajustar_obb`/`transformar_obb` con cizalla (solo comprobé el convenio de ángulo y sentido, que coincide con `utils::converters::obb_to_aabbox`).
- Frontend: `src/features/import/components/ImportDialog.tsx`, `MergeTixDialog.tsx` y el cuerpo de `AugmentationPanel.tsx` (solo busqué semilla y visibilidad). Tampoco miré `src/features/export/components/FormatSelector.tsx`.
- `store::io::leer_ruta` / cifrado, `state.create_project` y la política de nombres de `sanitize_filename` en `upload_image_bytes`.
- `training/dataset.rs` más allá de `repartir_y_aumentar` y el inicio de `split_plan` (es del área de entrenamiento).
- Zip slip: `restore_full_project` usa `enclosed_name()`, así que lo traté como cubierto. Los demás importadores no extraen a disco (leen en memoria), por lo que no hay ruta que explotar, pero no revisé `medical/import.rs`.
