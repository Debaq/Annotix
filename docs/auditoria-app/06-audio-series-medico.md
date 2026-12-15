# Auditoría 06 — audio, series temporales, tabular, clasificación, médico

Solo lectura. Rutas relativas a /home/nick/Escritorio/Proyectos/Annotix. Ordenado de más a menos grave.

## ALTA

### 1. El editor tabular guarda solo las 100 primeras filas y trunca el CSV original
- Gravedad: alta | Certeza: confirmado
- `src/features/tabular/hooks/useTabularData.ts:85` (`loadPreview(dataId, maxRows = 100)`), `src/features/tabular/components/TabularView.tsx:361-365` (`initialRows={preview.rows}`, `onSave={handleSaveRows}`), `src-tauri/src/store/tabular.rs:131-165` (`update_tabular_rows`).
- La pestaña "Edit Data" carga como filas editables el preview (máx. 100 filas). Al pulsar Guardar, `update_tabular_rows` reescribe el CSV completo con esas filas. Subir un CSV de 5.000 filas, abrir "Edit", cambiar una celda y guardar deja el archivo con 100 filas, sin aviso. Los contadores `rows` se actualizan, así que parece normal.
- Arreglo: el editor solo debe operar sobre tablas completas (p. ej. si `totalRows <= preview.rows.length`) o el backend debe aceptar parches por fila/rango en lugar de reemplazar el archivo.

### 2. NIfTI: se ignora la orientación (sform/qform) y los cortes salen girados/invertidos; el espaciado no corresponde al eje
- Gravedad: alta | Certeza: confirmado
- `src-tauri/src/medical/nifti.rs:128-149` (indexación directa), `:113` (`pixdim[1..4]`), `src-tauri/src/medical/import.rs:331-334`.
- El corte se arma con `volumen[[a,b,i]]` sin mirar la matriz de orientación. En un NIfTI RAS/LAS típico la fila 0 es la inferior/posterior, así que la imagen sale vertical-invertida en axial y boca abajo en coronal/sagital; los volúmenes LAS salen además espejados izquierda/derecha. Para un estudio biomédico eso es lateralidad invertida sin ningún aviso. Además `pixel_spacing` guarda siempre `[dx,dy,dz]` completo, aunque el corte coronal tiene como espaciado en plano `[dx,dz]`; para DICOM `pixel_spacing` es `[fila, columna]`, así que el mismo campo significa cosas distintas. No se leen las unidades (`xyzt_units`, puede ser µm).
- Arreglo: reorientar a una convención fija (RAS/LPS) usando sform/qform antes de cortar, y guardar el espaciado en plano del eje elegido y su unidad.

### 3. DICOM: MONOCHROME1 no se invierte y RGB se lee como si fuera gris (imagen corrupta sin error)
- Gravedad: alta | Certeza: confirmado (no hay ninguna referencia a PhotometricInterpretation fuera de los tests)
- `src-tauri/src/medical/dicom.rs:128-148`.
- Radiografías CR/DX usan con frecuencia MONOCHROME1 (0 = blanco): salen en negativo y con ventana invertida. En DICOM de color (ecografía, endoscopia) `to_vec` devuelve `w*h*3` muestras intercaladas y el código se queda con las primeras `w*h`: imagen en gris que es un tercio mal entrelazado, sin error. Una anotación hecha sobre eso es inválida.
- Arreglo: leer `PhotometricInterpretation` y `SamplesPerPixel`; invertir MONOCHROME1; para RGB convertir a luminancia o rechazar con error explícito.

### 4. Desidentificación: el nombre de archivo del DICOM/NIfTI se conserva en `name` y `file`, y `ProtocolName` (texto libre) se conserva; el informe no lo dice
- Gravedad: alta | Certeza: confirmado
- `src-tauri/src/medical/import.rs:142-145,235,271-274,346-349`; `src-tauri/src/medical/deident.rs:85` (`ProtocolName` en `A_CONSERVAR`), `:146-161` (avisos).
- `ImageEntry.name` es el nombre original del archivo y `file` es `{uuid}_{nombre}.png`. Los exports de hospital suelen llamarse `APELLIDO_NOMBRE_MRN.dcm`; ese texto viaja al `project.json`, a los exports y a P2P. Los avisos estándar mencionan píxeles, UID, etiquetas privadas y PS3.15, pero no el nombre de archivo (el comentario de NIfTI lo asume "cosa de quien lo nombró"; para DICOM no hay ni eso). `ProtocolName` y `BodyPartExamined` son texto libre que algunos equipos rellenan con datos del paciente. Tampoco se comprueba `BurnedInAnnotation (0028,0301)` para avisar de texto quemado cuando el propio archivo lo declara. Con NIfTI solo, `warnings` queda vacío y el diálogo no muestra ningún aviso.
- Arreglo: nombrar la imagen con un identificador neutro (seudónimo + índice) y no el nombre de archivo; añadir un aviso estándar sobre nombres; avisar si `BurnedInAnnotation=YES`; sanear o descartar `ProtocolName`; emitir avisos también para NIfTI.

### 5. Series temporales: `mutate` lee `next` fuera del updater y puede guardar la lista vacía
- Gravedad: alta (si ocurre, borra todas las anotaciones) | Certeza: sospecha
- `src/features/timeseries/hooks/useTSAnnotations.ts:55-71`.
- `next` se asigna dentro de `setAnnotations(prev => …)`, pero se lee en `run` (microtarea posterior). React solo ejecuta el updater de forma inmediata si la fibra no tiene otras actualizaciones pendientes; si las hay (p. ej. `setTempAnnotation` de `onHover` en el mismo tick), el updater corre en el render, después de `run`, y se envía `saveAnnotations(..., [])`: el backend deja la serie en `pending` y se pierden todas las anotaciones mientras la UI aún las muestra. El fix de T8 resolvió el estado obsoleto pero depende de este orden.
- Arreglo: mantener un `annotationsRef` con la lista vigente, calcular `next` desde él y hacer `setAnnotations(next)` después.

## MEDIA

### 6. NIfTI: "reventanear" destruye la imagen (la copia cruda es el gris de 8 bits ya ventaneado)
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/medical/import.rs:320-327` (guarda `corte.gray` como "crudo"), `:366-411` (`rewindow_image`), `src/features/medical/components/WindowControl.tsx:77` (se muestra si hay `rawFile`).
- En NIfTI, el "raw 16 bits" son los valores 0-255 ya ventaneados, pero `window_center/width` se guardan en unidades del volumen. El panel de ventana aparece, y aplicar un preset (pulmón −600/1500, etc.) o un valor en unidades reales vuelve a ventanear 0-255 con una ventana de otra escala: resultado negro/blanco. Además el doc dice que se puede re-ventanear.
- Arreglo: guardar el corte con los valores originales (float → 16 bits con slope/intercept como en DICOM), o no ofrecer WindowControl para `sourceFormat === 'nifti'`.

### 7. NIfTI 4D (fMRI, DWI): panic al indexar con 3 índices
- Gravedad: media | Certeza: confirmado por lectura (ndarray)
- `src-tauri/src/medical/nifti.rs:121-144`.
- Se acepta `forma.len() >= 3`, pero se indexa `volumen[[a,b,i]]` sobre un `ArrayD`: con 4 dimensiones ndarray hace panic. El comando se ejecuta en el runtime async; un volumen 4D común aborta la tarea de importación.
- Arreglo: exigir exactamente 3 dimensiones efectivas o fijar el índice de las dimensiones extra (p. ej. volumen 0) y avisar.

### 8. Pseudónimo del sujeto reversible por diccionario; el doc afirma que "no se puede deshacer"
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/medical/deident.rs:136-139`; `docs/ingesta-medica.md` (sección "El seudónimo").
- La sal es el id del proyecto (UUID guardado en claro en `project.json` y en la ruta de la carpeta) y se trunca a 48 bits. Los MRN hospitalarios son secuenciales o de formato conocido: quien tenga el proyecto compartido y el rango de MRN reconstruye la tabla en segundos. Sin PatientID (`subject_pseudonym = None`) las imágenes del mismo paciente quedan sin sujeto y el reparto puede partirlo entre train/test (fuga).
- Arreglo: HMAC con un secreto por instalación/estudio, no con un valor guardado en el proyecto; y avisar cuando falta PatientID.

### 9. DICOM multi-frame: se decodifican todos los fotogramas y solo se usa el primero, sin avisar
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/medical/dicom.rs:128-147`.
- `decode_pixel_data()` + `to_vec::<f64>()` convierte la serie entera a f64 (un cine US de 500 fotogramas 512x512 son ~1 GB) para luego `take(w*h)`. El informe de importación no avisa de que se descartaron N-1 fotogramas (el doc lo menciona como límite, pero el usuario no lo ve en el diálogo). Además, sin `InstanceNumber`/posición, las imágenes de una serie multi-archivo pierden su orden (`slice_index` es `None` en DICOM).
- Arreglo: leer solo el fotograma 0 (`to_vec_frame`), añadir aviso en el informe si `NumberOfFrames > 1`, y guardar `InstanceNumber`/`ImagePositionPatient` ordinal en `MedicalInfo`.

### 10. Audio: borrar el último evento/segmento no se guarda (autoguardado se salta la lista vacía)
- Gravedad: media | Certeza: confirmado
- `src/features/audio/components/SoundEventDetectionAnnotator.tsx:107`, `src/features/audio/components/SpeechRecognitionAnnotator.tsx:285`.
- `if (events.length === 0) return;` / `if (segments.length === 0) return;`: tras eliminar la última región el autoguardado no corre, y al recargar reaparece. Con SED el usuario cree haber dejado el audio sin eventos y el export lo incluye.
- Arreglo: distinguir "carga inicial" de "lista vacía por edición" (ya existe `skipAutoSaveRef` en el de voz) y guardar también la lista vacía.

### 11. Audio: deseleccionar la clase en clasificación no persiste
- Gravedad: media | Certeza: confirmado
- `src/lib/tauriDb.ts:460` (`classId: data.classId ?? null`), `src-tauri/src/store/audio.rs:304` (`if let Some(cid) = class_id` y `cid < 0` para borrar), `src/features/audio/components/AudioClassificationAnnotator.tsx:77-90`.
- El front envía `null` al quitar la clase, y el backend interpreta `None` como "no cambiar"; solo borra con un valor negativo que nadie envía. La clase vieja sigue en disco y se exporta en `metadata.csv`.
- Arreglo: enviar `-1` cuando `classId === null` (o usar `Option<Option<i64>>`).

### 12. Series temporales: la primera clase (id 0) se pierde al crear anotaciones
- Gravedad: media | Certeza: confirmado
- `src/features/timeseries/components/TimeSeriesCanvas.tsx:306` (`finishDrawing(activeClassId || undefined)`).
- T4 se corrigió solo para el color. Con `activeClassId === 0` (la primera clase) se guarda `classId: undefined`: la anotación queda sin clase, y en `timeseries_export.rs` `label_at` cae a escribir el nombre del tipo (`"range"`) en vez de la clase. Mismo patrón en voz: `if (!speakerId …)` en `SpeechRecognitionAnnotator.tsx:60,65` trata el hablante 0 como sin hablante (sin color ni nombre).
- Arreglo: usar `?? undefined` y comparaciones `== null`.

### 13. Audio: cambios pendientes del debounce se pierden al navegar a otro audio
- Gravedad: media | Certeza: confirmado
- `src/features/audio/components/SoundEventDetectionAnnotator.tsx:105-114` (1 s), `SpeechRecognitionAnnotator.tsx:278-291` (1,5 s), `AudioAnnotator.tsx:56-72`.
- El cleanup del `useEffect` cancela el temporizador al cambiar `audio.id`; los botones Prev/Next, el click en la galería y las herramientas de edición no vacían la cola. Solo "Tab" (`handleSaveAndNext`) la vacía. Editar y pasar al siguiente en menos de 1-1,5 s pierde la edición. En `SoundEventDetectionAnnotator` ni siquiera existe guardado-y-siguiente.
- Arreglo: hacer flush del guardado pendiente en el cleanup/antes de navegar.

### 14. CSV de series: sin elección de delimitador ni decimal; los CSV regionales fallan o rellenan huecos
- Gravedad: media | Certeza: confirmado
- `src/features/timeseries/components/CSVImporter.tsx:80-86` (solo envía `hasHeader` y `timestampColumn`), `src-tauri/src/commands/csv_commands.rs:53-62,311` (delimitador `,` por defecto, `parse::<f64>()`).
- Un CSV de Excel en español/alemán (`;` y `1,5`) se lee como una sola columna: "No value columns selected". Si el delimitador es `,` con comas decimales entre comillas, cada celda `"1,5"` falla `parse::<f64>` y se cuenta como valor faltante: la serie sale casi vacía y el informe lo atribuye a "huecos". Tampoco hay detección de codificación: un CSV Latin-1 con acentos en alguna columna de texto provoca errores UTF-8 por fila que se cuentan como `skippedMalformed`.
- Arreglo: detectar `;`/tab por las primeras líneas, aceptar coma decimal cuando el delimitador no es coma, y exponer el delimitador en la UI.

### 15. Tabular: el tipo de columna se calcula mal en archivos de más de 10.000 filas
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/store/tabular.rs:326-340`.
- Las estadísticas solo cuentan las primeras 10.000 filas (`STATS_SAMPLE_LIMIT`), pero `non_null = row_count - null_counts[i]` usa el total de filas. En un CSV de 100.000 filas con una columna completamente numérica, `numeric_counts = 10.000` y `non_null = 100.000`: razón 0,1, así que no se clasifica `numeric`. Cualquier columna numérica en archivos > ~11.100 filas pasa a `categorical`/`text` y el selector de columnas/entrenamiento se equivoca. `unique_count` y `null_count` también son del muestreo, no del total.
- Arreglo: usar `sample_rows = min(row_count, 10_000)` como denominador y etiquetar los conteos como muestrales.

### 16. Tabular/upload: delimitador solo `,`, filas irregulares abortan, y el archivo copiado queda huérfano si falla
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/store/tabular.rs:41-52,200-215`.
- `upload_tabular_file` copia primero el archivo y luego parsea; con `;` toda la tabla es una columna, y con una fila irregular (`flexible` no activado) devuelve `Error leyendo fila` y deja el archivo en `tabular/` sin entrada en el proyecto. Los valores con coma decimal no son numéricos (mismo problema que el hallazgo 14). Las celdas `"null"`, `"nan"`, `"NA"` cuentan como nulos pero `"N/A"`, `"-"`, `"?"` no.
- Arreglo: detectar delimitador, `flexible(true)` en el análisis, y borrar la copia si falla el parseo.

### 17. Tabular: reescritura no atómica del CSV (pérdida si falla a mitad)
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/store/tabular.rs:149-163`.
- `csv::Writer::from_path` trunca el destino antes de escribir; si una fila tiene un número distinto de campos que la cabecera (`flexible` desactivado por defecto) el error llega a mitad de escritura y el CSV queda cortado, sin copia previa. A diferencia de `project.json` y de las series, aquí no hay `.tmp` + rename.
- Arreglo: escribir en `.tmp` y renombrar, validando la longitud de cada fila antes.

### 18. Audio: `loudnorm` sube la frecuencia de muestreo a 192 kHz
- Gravedad: media | Certeza: confirmado (comportamiento conocido de ffmpeg sin `-ar`)
- `src-tauri/src/commands/audio_edit_commands.rs:431-437`.
- Sin `-ar`, `loudnorm` remuestrea a 192 kHz. El audio normalizado se guarda con ese `sample_rate` (el `probe_sample_rate` lo refleja), pesa 4-12 veces más y puede romper el entrenamiento/export que espera 16/22/44,1/48 kHz. Con fuentes mp3/ogg además se re-codifica con pérdida (la salida conserva la extensión). `probe_sample_rate` cae a 44100 si falla ffprobe (`:48-70`), "frecuencia asumida".
- Arreglo: pasar `-ar <sr original>` y, para fuentes con pérdida, forzar salida WAV.

### 19. Audio: la subida fija duración 0, frecuencia 16000 e idioma "en" (metadatos inventados)
- Gravedad: media | Certeza: confirmado
- `src/features/audio/components/AudioGallery.tsx:42`, `src/features/audio/components/TtsRecorder.tsx:192`.
- `audioService.upload(project.id, path, 0, 16000, 'en')` para todos los archivos: `duration_ms = 0`, `sample_rate = 16000` (aunque sea de 44,1 kHz) e idioma inglés aunque el proyecto sea otro. La galería muestra `--:--`. Si algún flujo posterior (export, training, contrato) usa `sample_rate`/`language`, usa datos falsos. Solo se corrige en los audios editados (ffprobe).
- Arreglo: sondear con ffprobe al subir (ya existe en el backend) en vez de confiar en el front; usar el idioma del proyecto.

### 20. Audio: `get_audio_data` devuelve `Vec<u8>` como array JSON de números
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/commands/audio_commands.rs:94-100`, `src/lib/tauriDb.ts:getAudioData` (`number[]`), `src/features/audio/services/audioService.ts`.
- Un WAV de 50 MB viaja como JSON de 50 M números (cientos de MB de string): bloquea el webview y puede agotar memoria; se hace cada vez que se abre un audio. Después se decodifica con `decodeAudioData` (PCM completo en memoria).
- Arreglo: devolver bytes en `tauri::ipc::Response`, o servir el archivo por `convertFileSrc`/protocolo asset.

### 21. Audio: las ediciones crean un audio nuevo sin las anotaciones, y las listas no se refrescan
- Gravedad: media | Certeza: confirmado (parte de refresco: sospecha)
- `src-tauri/src/store/audio.rs:244-271` (`add_audio_from_file`), `src/features/audio/hooks/useAudio.ts` (sin listener de `db:audio-changed`), `src/features/audio/components/AudioAnnotator.tsx:109`.
- Es no destructivo (bien: el original se conserva), pero recortar/cortar/borrar/silenciar/partir deja el audio nuevo con `events`, `segments` y `transcription` vacíos, sin remapear los tiempos; el usuario que había anotado antes y luego recorta pierde esas marcas (solo siguen en el original). `useAudio` no escucha el evento, y `onComplete: reload` solo recarga el audio actual, así que `audioList` (galería/Prev-Next) puede no mostrar los nuevos hasta recargar. Tampoco se valida `start < end` ni que los extremos caigan dentro de la duración.
- Arreglo: ofrecer copiar/remapear las anotaciones al derivado, escuchar `db:audio-changed` en `useAudio`, y validar rangos en backend.

### 22. Exportadores de audio: nombres duplicados y campos CSV sin comillas
- Gravedad: media | Certeza: confirmado
- `src-tauri/src/export/audio_export.rs:15-16,48,111,150,193-198`.
- La ruta en el ZIP es `{carpeta}/{audio.name}` y `name` es el nombre original: dos subidas del mismo archivo (o dos ediciones con el mismo prefijo) generan entradas duplicadas en el ZIP y filas ambiguas en `metadata.csv`; al extraer una pisa a la otra. `file_name` se escribe sin comillas (HF, clasificación, eventos), así que un nombre con coma rompe el CSV. LJSpeech mete la transcripción tal cual: un `|` o un salto de línea rompe la fila, y los archivos en `wavs/` conservan extensión mp3/webm. El CSV de eventos omite los audios sin eventos pero sí copia su audio al ZIP.
- Arreglo: usar un nombre único (`{id8}_{name}`), `csv_field` para todas las celdas, y transcodificar a WAV en LJSpeech.

### 23. Series temporales: carga de anotaciones sin cancelación y borrador que viaja entre series
- Gravedad: media | Certeza: confirmado (carrera) / sospecha (impacto)
- `src/features/timeseries/hooks/useTSAnnotations.ts:31-47`, `src/features/timeseries/components/TimeSeriesCanvas.tsx:112-143`.
- El `useEffect` de carga no tiene indicador de cancelación: si se cambia de serie rápido, la respuesta de la serie A puede llegar después y mostrarse como anotaciones de B; la siguiente edición guarda esa lista en B (`saveAnnotations(currentProjectId, timeseriesId, next)`). Además `tempAnnotation`/`isDrawing` no se reinician al cambiar de serie ni de herramienta: la herramienta "classification" deja `isDrawing=true` sin borrador (`startDrawing` no hace nada pero `setIsDrawing(true)`), y `finishDrawing` retorna antes de limpiarlo, así que el siguiente clic con otra herramienta "termina" en vez de empezar. Las herramientas punto/evento/anomalía exigen un segundo clic (en cualquier sitio) para guardar y usan el primero. Los cambios de otros pares/ventanas (`db:timeseries-changed`) no se reflejan en `annotations` (solo se lee al cambiar de id) y la próxima escritura pisa los cambios remotos.
- Arreglo: bandera `cancelled` en el efecto, resetear el borrador al cambiar de serie/herramienta, guardar de inmediato en punto/evento/anomalía y sincronizar `annotations` con la recarga.

## BAJA

### 24. Series temporales: una serie grande se dibuja entera y se recarga completa en cada guardado
- Gravedad: baja | Certeza: confirmado (rendimiento)
- `src/features/timeseries/components/TimeSeriesCanvas.tsx:171-194`, `src/features/timeseries/hooks/useCurrentTimeSeries.ts` (recarga `getById` completo con `db:timeseries-changed`), `src-tauri/src/store/timeseries.rs:101-130`.
- Chart.js dibuja todos los puntos (`pointRadius: 2`, sin decimación) y `labels` es un array de strings con cada marca; cada anotación guardada emite `db:timeseries-changed` y el hook vuelve a pedir la serie con sus datos completos (hasta 256 MB de CSV, ya en memoria dos veces: `Vec<Option<f64>>` + JSON). Series de >100.000 puntos dejan la UI sin respuesta. Los rangos/puntos con marcas fuera de la serie se anclan al punto más cercano (`indexOfTimestamp`), así que una anotación fuera del rango se dibuja en el extremo.
- Arreglo: activar `decimation`/`parsing:false`, no recargar datos cuando solo cambian anotaciones, y descartar (o marcar) anotaciones fuera del rango de la serie.

### 25. Series temporales: fechas ambiguas, marcas de tiempo mostradas como 1970 y export con epoch
- Gravedad: baja | Certeza: confirmado
- `src-tauri/src/commands/csv_commands.rs:113-127`, `src/features/timeseries/components/TimeSeriesAnnotationsList.tsx:53-57`, `src-tauri/src/export/timeseries_export.rs:150`.
- `%d/%m/%Y` va antes que `%m/%d/%Y`: `03/04/2020` siempre se lee 3 de abril aunque el archivo sea estadounidense (solo cae al segundo formato cuando el día > 12), y un archivo mixto se interpreta fila a fila con distinto criterio. La lista de anotaciones hace `new Date(timestamp).toLocaleString()`: con índice de fila o segundos relativos (`timestampFormat = rowIndex/numeric`) muestra "1/1/1970". El export CSV escribe `timestamp` como epoch ms y pierde la fecha ISO original. No se valida que las marcas estén ordenadas ni sin duplicados (`indexByTimestamp` queda con la primera).
- Arreglo: elegir el orden d/m vs m/d a partir de toda la columna (o pedirlo), formatear según `timestampFormat`, y ordenar/validar al importar.

### 26. Clasificación de imagen: no se puede quitar una etiqueta con el botón, y no hay guardado al cambiar de imagen
- Gravedad: baja | Certeza: confirmado
- `src/features/classification/components/ClassificationPanel.tsx:92-95` (`disabled={selectedLabels.length === 0}`), `src/features/classification/hooks/useClassification.ts:12-30,47-52`.
- Tras "Limpiar", el botón Guardar queda deshabilitado, así que solo Ctrl+S (evento `annotix:save`) puede borrar la anotación. En modo etiqueta única no se puede deseleccionar. Las etiquetas elegidas y no guardadas se pierden al navegar a otra imagen (el efecto `[image]` restablece `selectedLabels`).
- Arreglo: habilitar Guardar cuando hay anotación previa y guardar al cambiar de imagen.

### 27. Tabular: `create_tabular_data` usa el nombre sin sanear en la ruta
- Gravedad: baja | Certeza: confirmado
- `src-tauri/src/store/tabular.rs:83`.
- `format!("{}_{}.csv", id8, name.replace(" ", "_"))` y luego `tabular_dir.join(...)`: un nombre con `../` sale del directorio (escribe un CSV fuera del proyecto). `upload_tabular_file` sí usa `sanitize_filename`. También `save_tts_recording` (`store/audio.rs:~389`) interpola `sentence_id` y `file_ext` recibidos del front en el nombre del archivo, sin sanear. `get_timeseries(id)` y los demás comandos con ids construyen `{id}.json` sin validar que el id sea un UUID. Se necesita acceso local a la UI/API, por eso la gravedad es baja.
- Arreglo: pasar nombre/ext/id por `sanitize_filename` o validar UUID.

### 28. Médico: otros detalles de ventana y metadatos
- Gravedad: baja | Certeza: confirmado (lectura) / sospecha (ImagerPixelSpacing)
- `src-tauri/src/medical/windowing.rs:55-73`, `src-tauri/src/medical/dicom.rs:207-211`, `src-tauri/src/medical/dicom.rs:98-112`.
- `ventana_automatica` fuerza `width >= 1.0`: en volúmenes normalizados a [0,1] o en float pequeños toda la imagen cae en un tramo de ancho 1 y se ve plana. No se usa `PixelPaddingValue` (aire fuera del campo de visión en CT, −2000/−3024) ni `VOILUTFunction` (sigmoide), y la fórmula de ventana no sigue la definición DICOM (c−0,5, w−1). Las radiografías CR/DX traen `ImagerPixelSpacing` (0018,1164) en lugar de `PixelSpacing` y quedan sin espaciado. Las edades ≥90 años se conservan exactas (HIPAA exige agruparlas).
- Arreglo: tratar cada caso explícitamente y avisar en el informe cuando falte el espaciado.

---

## Qué NO se revisó o se revisó superficialmente
- `src/features/timeseries/components/TimeSeriesTools.tsx`, `TimeSeriesGallery.tsx`, `src/features/audio/components/TtsProgress.tsx`, `TtsRecordingMode.tsx`, `TtsSentenceSetup.tsx`, `TtsRecorder.tsx` (solo líneas sueltas) y `hooks/useTtsSentences.ts`.
- `src/features/tabular/components/ColumnSelector.tsx` y `DataPreviewTable.tsx`.
- `src-tauri/src/medical/tests.rs` y los tests de `src-tauri/src/tests.rs` (no se ejecutó nada).
- Comandos `generate_tts_with_llm` y `LlmConfig` en `tts_commands.rs` (claves y red).
- Entrenamiento/preparación de datasets que consumen series, tabular y audio (fuera del área).
- Sincronización P2P de audio/tabular/series y cifrado en reposo de `audio/`, `tabular/` y `medical/` (se vio que `timeseries` cifra, no se comprobó el resto).
- `docs/biomedico-fase3b-biosenales.md` (solo se leyó por encima; no se verificó el código de biosenales que describe).
- Compatibilidad de formatos DICOM comprimidos (JPEG2000, JPEG-LS) con las features de `dicom-pixeldata`.
