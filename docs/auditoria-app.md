# Auditoría de toda la app

Fecha: 2026-12-15. Versión auditada: 2.11.0 más los commits `6c2c173` y `8eb9e9d`.

## Cómo se hizo y cuánto fiarse

- Ocho agentes (Claude Sonnet) leyeron cada uno un área del código, en solo lectura. Nadie ejecutó la app, tests ni builds.
- **Comprobé yo contra el código 23 hallazgos** (22 de los 48 de gravedad alta y uno medio, el de la CSP) y todos se confirmaron; van marcados con ✔. El resto son lectura de un agente sin segunda comprobación: tómalos como pistas buenas, no como hechos.
- Ningún área se leyó entera. Cada informe termina con la lista de lo que no se revisó.
- El canvas de anotación no está aquí: tiene su propio documento, `docs/auditoria-canvas.md`.
- En los informes por área, `RS/` abrevia `src-tauri/src/`.

| Área | Informe | Alta | Media | Baja |
|---|---|---|---|---|
| Entrenamiento | [01](auditoria-app/01-entrenamiento.md) | 8 | 14 | 3 |
| Almacenamiento y comandos | [02](auditoria-app/02-store-comandos.md) | 6 | 12 | 4 |
| P2P y acuerdo entre evaluadores | [03](auditoria-app/03-p2p.md) | 8 | 11 | 4 |
| Inferencia y SAM | [04](auditoria-app/04-inferencia-sam.md) | 7 | 15 | 3 |
| Importación, exportación, aumentación | [05](auditoria-app/05-import-export.md) | 9 | 10 | 6 |
| Audio, series, tabular, médico | [06](auditoria-app/06-audio-series-medico.md) | 5 | 18 | 5 |
| Vídeo, galería, proyectos, núcleo | [07](auditoria-app/07-video-galeria-proyectos.md) | 3 | 12 | 9 |
| Seguridad y configuración | [08](auditoria-app/08-seguridad.md) | 2 | 11 | 10 |
| **Total** | | **48** | **103** | **44** |

Varios hallazgos aparecen en dos informes (el id de clase reutilizado, el hilo de nube, el alcance de Tauri, las claves de nube), así que el número de problemas distintos es algo menor que 195.

## Estado de la reparación (2026-12-15)

Qué se comprobó: `cargo test --lib` (645 pasan, 0 fallan, 37 ignorados que necesitan Python; en este equipo hace falta `OPENSSL_LIB_DIR=/usr/lib/openssl-3 OPENSSL_INCLUDE_DIR=/usr/include/openssl-3` porque el sistema trae OpenSSL 4), `tsc --noEmit`, `eslint src --max-warnings 0` y `pnpm build`. **Nada se probó con la app en marcha**, ni P2P entre dos máquinas, ni un entrenamiento real, ni un DICOM o NIfTI de hospital.

Los números son los de cada informe. «Parcial» quiere decir que una parte del hallazgo sigue abierta.

| Informe | Reparado | Parcial | Sin reparar |
|---|---|---|---|
| 01 Entrenamiento | 1–8 (tarea de segmentación por instancias, trabajos huérfanos, cancelación y sondeo en nube, nombres de imagen repetidos, un solo traductor de configuración, doble aumentación, barajado), 9 | 14 (comillas en `data.yaml`; los nombres de clase siguen usándose como carpeta en clasificación) | 10–13, 15–25 |
| 02 Almacenamiento | 1, 2, 3, 4, 5, 6, 13, 15, 16, 21 | 10 (hay `sync_all`; no hay copia `.bak`) | 7, 8, 9, 11, 12, 14, 17–20, 22 |
| 03 P2P | 2, 14, 15, 21 | — | 1, 3–13, 16–20, 22, 23 |
| 04 Inferencia y SAM | 1, 3, 4, 6, 7, 9, 15, 17, 19, 21, 23 | 2 (sin `eval` ni inyección; el `.pt` sigue siendo pickle sin validar), 5 (ONNX con CLAHE/fundus se rechaza con un error que manda al `.pt`; no se implementó el preprocesado en ONNX), 8 (dimensiones del buffer descifrado; falta la orientación EXIF, que no aplica nadie en la app; el `.pt` sigue sin leer imágenes cifradas), 10 (caché privada y procedencia fijada por el servidor; sigue en HTTP con el token en la URL), 13 (comandos SAM e inferencia asíncronos; AMG sin cancelación), 22 (`assist.propose` con el recuento real; la cola `predictions` sigue sin alimentarse), 25 (tamaño de entrada del modelo y nombres con apóstrofo; falta leer `task` de la metadata, hashear en streaming y limitar el zip) | 11, 12, 14, 16, 18, 20, 24 |
| 05 Importación y exportación | 1–9 (YOLO, COCO y máscaras con ida y vuelta, índices densos, fondos, escritura a `.part`), 10, 11, 14, 18 | 19 (`data.yaml` avisa de que no hay partición; sigue apuntando val a train), 23 (nombres únicos en el dataset de entrenamiento; no revisado en la aumentación desde la galería) | 12, 13, 15–17, 20–22, 24, 25; los avisos de importación se calculan pero no se muestran en la interfaz |
| 06 Audio, series, tabular, médico | 1–7, 9–12, 17, 27 | — | 8, 13–16, 18–26, 28 |
| 07 Vídeo, galería, proyectos | 3–6, 8, 10, 11, 14, 17, 19, 22 | 7, 12, 13, 16, 21, 24 | 9, 15, 18, 20, 23 |
| 08 Seguridad | 1, 2, 3, 6, 8, 11, 15, 16, 17, 22, 23 | 5 (sin `fs` remove/rename; **la CSP sigue en `null`** y el ámbito de `fs`/asset sigue amplio), 9, 10, 12, 14, 19, 20, 21 | 4, 7, 13, 18 |

### Cambios de comportamiento que hay que conocer antes de publicar

- **Máscaras U-Net:** el PNG guarda el índice de clase (0 = fondo, i+1 = clase en la posición i). Un dataset exportado con una versión anterior no se lee igual.
- **Reparto con semilla explícita:** usa un barajado nuevo; el reparto cambia respecto de la versión anterior con la misma semilla. Con la semilla derivada del proyecto (el caso por defecto) no cambia.
- **Inferencia ONNX** de un modelo entrenado con CLAHE o recorte de fondo de ojo devuelve un error en vez de inferir sin ese preprocesado.
- **Relanzar la inferencia** ya no borra las anotaciones de IA revisadas.
- **NIfTI:** los cortes salen en convención radiológica (derecha del paciente a la izquierda de la imagen) y el índice de corte se cuenta sobre el eje anatómico. Un volumen importado antes y vuelto a importar ahora puede salir girado o espejado respecto del anterior: las anotaciones hechas sobre la importación vieja no valen para la nueva.
- **DICOM:** MONOCHROME1 se invierte, el color se pasa a grises, `ProtocolName` ya no se guarda y la imagen recibe un nombre neutro en vez del nombre del archivo.
- **MCP:** las herramientas destructivas exigen además `ANNOTIX_MCP_ALLOW_DESTRUCTIVE=1` al registrar el servidor, y `export` no sobrescribe un archivo existente.
- **Cifrado:** quitar una frase pide la frase de otra ranura. Un `audit.jsonl` con una línea que no descifra ya no se trunca: la escritura falla y el archivo queda intacto.
- **Vídeo:** borrar un track borra también sus cajas ya consolidadas; Supr sobre el único keyframe ya no borra el track.
- **Clases:** borrar una clase con anotaciones pide confirmación con el recuento de lo que se pierde.
- **Editor tabular:** carga la tabla entera antes de editar (antes guardaba solo las 100 primeras filas y truncaba el CSV).
- **Inferencia ONNX con letterbox:** la imagen entra con su proporción y relleno gris 114, como en Ultralytics. Las detecciones de imágenes no cuadradas cambian respecto de la versión anterior y deberían acercarse a las del `.pt`. La clasificación escala el lado corto y recorta al centro.
- **Tamaño de entrada:** un ONNX con tamaño fijo usa ese tamaño aunque la configuración diga otro.
- **Cajas al borde:** se recortan extremo por extremo; las que caen enteras en el relleno se descartan.
- **Inferencia `.pt`:** las clases se resuelven igual que en ONNX (mapeo, nombre, clase única o autocreación). Antes se descartaban en silencio las que no casaban por nombre.
- **Servidor LAN:** la procedencia de las anotaciones la fija el servidor. Una predicción movida desde el cliente queda como `corrected`, y lo nuevo como `manual`.
- **Cifrado:** audio, vídeo, CSV, grabaciones TTS, miniaturas de fotogramas y `mcp.json` entran cifrados y se leen descifrados. Antes, los que cifraba la conversión dejaban de leerse. ffmpeg trabaja sobre una copia en claro temporal (ver `docs/cifrado-en-reposo.md`).
- **Grabación TTS:** solo admite las extensiones wav, webm, ogg, mp4, mp3, m4a y flac.

### Lo más importante que sigue abierto

- **P2P (03):** casi todo el informe. Reparto de trabajo que asigna todo al anfitrión, reglas y roles congelados en los colaboradores, clases que no se sincronizan, borrados que reaparecen, escrituras sin verificar el rol. Tocan el protocolo y no se pueden comprobar sin dos nodos.
- **CSP y ámbito de Tauri (08-5, 02-7):** hay una política propuesta pero sin aplicar, porque no se pudo probar que la app arranque con ella.
- **Claves de nube (08-7)** y **`.pt` como pickle (04-2)**.
- **Orientación EXIF (04-8):** ningún módulo de Rust la aplica y el navegador sí. Un JPEG con orientación 6 u 8 puede dar coordenadas de inferencia y SAM transpuestas respecto de lo que se ve. Es transversal: afecta también a las dimensiones guardadas al subir.
- **Servidor LAN (04-10):** HTTP en claro con el token en la URL.

## Lo más grave, por tema

Entre paréntesis, informe y número de hallazgo.

### 1. Datasets y modelos que salen mal sin avisar

Esto es lo que más pesa para un uso científico: el resultado parece normal y no lo es.

- ✔ **Exportar YOLO de segmentación escribe etiquetas vacías.** `include_segmentation` se ignora y `generate_label` solo trata cajas y OBB; las imágenes se leen como fondo al entrenar. (05-1)
- ✔ **YOLO con keypoints exporta `.txt` vacíos, y OBB pierde la rotación** (se convierte en la caja envolvente). (05-2)
- ✔ **COCO: exportar y reimportar corre los ids de clase en 1** y la clase 0 se pierde: el exportador escribe ids desde 0 y el importador resta 1. (05-3)
- ✔ **Máscaras U-Net: la clase 0 vale 0, igual que el fondo**, y los valores van escalados a 0–255 en vez de ser índices. (05-4)
- Máscaras U-Net: en los solapes gana la última anotación sin criterio, y una máscara de otro tamaño se recorta en la esquina. (05-5)
- Importar máscaras U-Net convierte cualquier PNG gris en una máscara que cubre toda la imagen, con una sola clase. (05-6)
- Con ids de clase no contiguos, el YOLO exportado no se puede entrenar ni reimportar bien. (05-7)
- ✔ **Las imágenes marcadas como fondo se omiten de la exportación**, aunque el entrenamiento local sí las usa; y una imagen cuyas anotaciones no caben en el formato sale como fondo falso. (05-8)
- ✔ **El front manda la tarea `detect` para 11 tipos de proyecto** (multietiqueta, landmarks, todas las series temporales): se entrena y se mide otra tarea. Es un catálogo duplicado entre Rust y el front. (01-1)
- Dos imágenes con el mismo nombre original se pisan al preparar el dataset: una se pierde y su etiqueta se aplica a la otra. Frecuente en biomédico (`IM0001.png` de dos pacientes). (01-2)
- En nube y en el paquete descargable se descartan los hiperparámetros YOLO de la interfaz. (01-5)
- En YOLO local, la aumentación ya materializada se vuelve a aplicar en línea. (01-6)
- ✔ **Una semilla de reparto escrita por el usuario (1, 42, 123…) da un barajado casi determinista**: `j = (seed·i + 7) mod (i+1)` equivale a `(7 − seed) mod (i+1)`. El comentario del código dice que se conserva por compatibilidad. (01-8)
- ✔ **Inferencia OBB, pose y clasificación guardan datos con un esquema que el front no entiende** (`angle` en radianes y esquina en vez de centro y grados; `keypoints` en vez de `points`; una caja de 1 px para clasificación). (04-4, 04-7)
- La inferencia ONNX ignora el CLAHE y el recorte de fondo de ojo con los que se entrenó el modelo (solo un aviso en el log); en la ruta Python, el recorte desplaza todas las cajas. (04-5)
- La inferencia ONNX estira la imagen en vez de hacer letterbox: el mismo modelo da resultados distintos en `.pt` y en `.onnx`. (04-6)

### 2. Pérdida de datos

- ✔ **Borrar una clase y añadir otra en el mismo diálogo fusiona las anotaciones de la borrada en la nueva.** El front asigna `max(id)+1` y `save_classes` toma ese id por el de la clase que existía. (02-1, 07-1)
- Borrar una clase elimina sin aviso sus anotaciones, tracks de vídeo enteros y eventos de audio; reordenar o borrar no remapea las capas de lectura múltiple ni los filtros guardados. (07-2, 07-3)
- ✔ **Relanzar la inferencia borra todas las anotaciones con `source == "ai"`, incluidas las ya revisadas y aceptadas.** (04-1)
- ✔ **El hilo de entrenamiento en nube lee y escribe `project.json` por fuera de la caché.** La siguiente escritura normal pisa el estado del trabajo, y el hilo puede pisar anotaciones recién hechas. (01-3, 02-2)
- ✔ **El editor tabular guarda solo las 100 primeras filas** y trunca el CSV original. (06-1)
- ✔ **La exportación trunca el archivo de destino antes de validar**: un fallo destruye la exportación anterior y deja un zip incompleto. (05-9)
- Convertir el formato de las imágenes borra cada original antes de actualizar `project.json`; un cierre a mitad deja entradas apuntando a archivos que ya no existen. (02-3)
- La limpieza de fotogramas huérfanos corre antes de reservar la extracción y borra los de una extracción en curso. (02-4, 07-6)
- Un fallo de descifrado en el registro de auditoría cifrado trunca físicamente el registro. (08-2)
- Los trabajos de entrenamiento se quedan en «pending» para siempre si falla la preparación. (01-7)
- Sospecha, sin confirmar: en series temporales, `mutate` puede guardar la lista de anotaciones vacía. (06-5)

### 3. Datos médicos

- ✔ **NIfTI: se ignora la orientación (sform/qform).** Los cortes pueden salir invertidos o espejados izquierda-derecha, sin aviso. (06-2)
- ✔ **DICOM: MONOCHROME1 no se invierte y el color se lee como gris.** No hay ninguna lectura de `PhotometricInterpretation` fuera de los tests. (06-3)
- La desidentificación conserva el nombre de archivo original (`APELLIDO_NOMBRE_MRN.dcm`) en `name` y `file`, y conserva `ProtocolName`; el informe de desidentificación no lo menciona. (06-4)

### 4. Seguridad

- ✔ **`eval()` sobre metadatos de un archivo ONNX**: un modelo descargado ejecuta Python con los permisos del usuario. Además, `device` y las rutas se interpolan sin escapar en el script generado. (04-2)
- ✔ **Rutas sin validar.** `project_dir` concatena el id tal cual, así que `delete_project` con un id manipulado borra fuera de la carpeta de proyectos; `save_tts_recording` y `create_tabular_data` escriben con nombres sin sanear. (02-5, 02-6)
- ✔ **`csp: null` y alcance de archivos en todo `$HOME`**, con comandos genéricos de lectura y escritura que el front no usa. Cualquier script que llegue al webview alcanza todo el home. (02-7, 08-5, 08-6)
- ✔ **En un proyecto cifrado, el audio, el vídeo, los CSV, las miniaturas de fotogramas y `mcp.json` se escriben en claro**, contra lo que promete `docs/cifrado-en-reposo.md`. (08-1, 02-15)
- En P2P, cualquier portador del código de sesión puede escribir cualquier clave del documento (reglas, distribución, aprobaciones, cierre de sesión): el receptor no verifica el autor. (03-8)
- No hay forma de cancelar un entrenamiento en la nube: la función existe pero nadie la llama, y el trabajo sigue facturando. (01-4)
- Las claves de proveedores de nube están en claro en `config.json` y se entregan completas al front. (01-18, 08-7)

### 5. P2P: funciones que hoy no funcionan

- ✔ **`ActiveSession.peers` nunca se rellena.** El reparto de trabajo asigna todo al host, y con lectura múltiple el segundo evaluador no puede abrir la misma imagen. Combinado con que el canvas ahora respeta el permiso de edición, un colaborador queda en solo lectura en cuanto existe una distribución (antes dibujaba y el guardado se descartaba en silencio). (03-1)
- ✔ **Arreglado en esta pasada:** el front guardaba mal los eventos de reglas, distribución, lotes y aprobaciones (Rust los envía anidados), lo que dejaba los permisos sin definir y podía romper el render al redistribuir. (03-2)
- Las reglas y los roles quedan congelados en cada colaborador al unirse; los cambios del host no llegan a su Rust. (03-3)
- Los cambios de clases no se sincronizan después de crear la sesión. (03-4)
- Al unirse solo se espera `meta/project`: lo que llega después se pierde o se sustituye por valores por defecto, lo que puede romper el cegado. (03-5)
- Quien se une ve sin anotaciones cualquier imagen en la que escribieron dos autores. (03-6)
- El estado «entregada» de una lectura no viaja: el acuerdo entre evaluadores sale siempre «sin datos» en una sesión real. (03-7)

### 6. SAM

- El refinamiento puede aplicar el embedding o la máscara de otra imagen si falla el encode o se cambia de imagen a mitad. (04-3)

## Orden sugerido

1. **Exportación e importación** (tema 1, hallazgos 05-1 a 05-9). Son los que invalidan un dataset sin que nadie lo note, y casi todos son arreglos locales en `src-tauri/src/export/` e `import/`.
2. **Clases** (02-1, 07-2, 07-3). El id reutilizado es una pérdida silenciosa en una operación cotidiana.
3. **Inferencia** (04-1, 04-4, 04-7, luego 04-5 y 04-6). Primero lo que borra trabajo revisado, después los formatos, después el preprocesado.
4. **Entrenamiento** (01-1, 01-2, 01-3, 01-8). La tarea equivocada y la colisión de nombres afectan a resultados; el hilo de nube, a datos.
5. **Seguridad de bajo coste** (04-2 `eval`, 02-5 y 02-6 rutas, 08-5 CSP y alcance). Arreglos pequeños con mucho efecto.
6. **Médico** (06-2, 06-3, 06-4). Requieren decidir convenciones (RAS o LPS, cómo nombrar las imágenes).
7. **P2P** (tema 5). Es el área con más piezas a medio conectar; conviene decidir primero si se quiere mantener la lectura múltiple tal como está diseñada.
8. **Cifrado** (08-1). Pasar todas las escrituras de proyecto por `store::io`.

Dos decisiones son tuyas antes de tocar nada: si el barajado del reparto se corrige (cambia los splits de proyectos existentes con semilla manual) y si se mantiene el formato de máscaras U-Net actual por compatibilidad con datasets ya exportados.
