# Auditoría del canvas de anotación

Fecha: 2026-12-15. Alcance: `src/features/canvas/` (componente `AnnotationCanvas.tsx`, handlers, renderers, `useAnnotations.ts`) y su relación con atajos, SAM, P2P y vídeo.

Método: lectura completa del código. Los arreglos pasan `tsc`, `eslint` y `vite build`, pero **ninguno se probó en la app en marcha**: hace falta una pasada manual por cada herramienta antes de publicar.

## Arreglado

### Edición y dibujo

| Problema | Arreglo |
|---|---|
| Polígonos sin edición de vértices, ni dibujando ni después de cerrar | Vértices arrastrables, inserción en aristas, eliminación con clic derecho o doble clic (`PolygonRenderer`, `PolygonDraftRenderer`) |
| Keypoints y landmarks no se podían editar una vez guardados | Puntos arrastrables al seleccionar la anotación. Clic derecho: en landmarks elimina el punto; en keypoints lo oculta o lo muestra (el esqueleto va por índice y no admite huecos) |
| El borrador de landmarks no se repintaba al añadir puntos, ni dejaba mover o quitar puntos | `LandmarksHandler` avisa de cada cambio; el borrador usa el mismo renderer que el polígono |
| Los borradores desaparecían o se cancelaban al pasar a pan | Polígono, landmarks y keypoints siguen visibles con cualquier herramienta; Enter, Esc y Retroceso funcionan también desde pan |
| No había forma de quitar el último punto de un borrador | Retroceso, Supr o Ctrl+Z, en las tres herramientas de puntos |
| No se podía empezar una anotación encima de otra | Ctrl + clic (o Ctrl + arrastre) dibuja aunque haya una anotación debajo |
| El transformer escalaba polígonos en pantalla sin guardar nada | Solo se aplica a cajas y OBB |
| El botón derecho dibujaba igual que el izquierdo | Solo dibuja el izquierdo |
| Soltar el ratón fuera del canvas dejaba la caja «pegada» al cursor | `mouseup` global termina el trazo |

### Pérdida de trabajo

| Problema | Arreglo |
|---|---|
| Al cambiar de imagen se descartaban los borradores; la máscara recién pintada también, porque la guarda de guardado la rechazaba ya con la imagen nueva | `beforeImageChange.ts`: el canvas guarda lo que sea válido *antes* de que cambie la imagen. Un polígono con menos de 3 puntos se descarta con aviso |
| La máscara sin guardar se perdía al cambiar de herramienta dentro del segundo de autoguardado | Se guarda en vez de cancelarse |
| En una sesión P2P el canvas dejaba editar ítems no asignados y el guardado se descartaba en silencio | El canvas consulta `useP2pCanEdit`: sin permiso no hay herramienta de dibujo ni arrastre, y se muestra un aviso de solo lectura |
| Cambiar la clase activa reclasificaba lo seleccionado sin avisar | Se mantiene el comportamiento, con un aviso de cuántas anotaciones cambió (Ctrl+Z lo deshace) |

### Datos y precisión

| Problema | Arreglo |
|---|---|
| Cajas, OBB, keypoints y landmarks podían salirse de la imagen | Recorte a la imagen al dibujar, arrastrar y redimensionar (`utils/bounds.ts`). En OBB se recorta el centro; una caja girada aún puede asomar una esquina |
| Tamaño mínimo de caja fijo en 5 px de imagen | 5 px de pantalla, con suelo de 1 px de imagen: con zoom se anotan objetos pequeños |
| Radio para agarrar un keypoint fijo en píxeles de imagen | 12 px de pantalla |
| Anotaciones cuya clase ya no existe eran invisibles, pero seguían en los datos | Se pintan en gris con etiqueta `?` para poder borrarlas o reasignarlas |
| Inferencia rápida con confianza, IoU y dispositivo fijos; el panel no afectaba al botón del canvas ni al lote de la galería | `inferenceConfigStore.ts`: una sola configuración persistente para los tres |
| La huella de sincronización solo miraba cantidad e ids | Incluye la marca `updatedAt` más reciente: un cambio externo de geometría refresca el canvas |
| El trazo de cajas, polígonos y puntos engordaba con el zoom | Grosor constante en pantalla |
| Las etiquetas de clase crecían con el zoom y su ancho se estimaba mal en chino, japonés y coreano | `Label`/`Tag` de Konva: tamaño fijo en pantalla y ancho medido |

### Navegación y rendimiento

| Problema | Arreglo |
|---|---|
| Los atajos del canvas se disparaban al escribir en campos de texto | Guarda de `INPUT` / `TEXTAREA` / `contentEditable` |
| El `ResizeObserver` no se enganchaba con la primera imagen | Dependencia sobre la imagen cargada |
| Los botones de zoom acercaban hacia la esquina | Zoom alrededor del centro de la vista |
| El paneo podía sacar la imagen entera de la vista | Siempre queda un margen de 60 px visible |
| Cada movimiento del ratón repintaba el canvas entero (cruz de cajas, cursor del pincel) | La cruz y el cursor se mueven sobre el nodo de Konva, sin estado de React; los borradores repintan como mucho una vez por frame |
| `Math.min(...points)` por polígono en cada render | Recorrido simple (`topLeft`), sin riesgo de `RangeError` con contornos de SAM |
| Los bitmaps de la máscara no se liberaban | `close()` del bitmap de dos generaciones atrás |
| `console.log` en cada clic y código muerto en `BBoxHandler` | Eliminados |
| Textos fijos sin traducir | Pasan por i18n |

## Comprobado: no era un fallo

- **Modo vídeo.** El puente de vídeo solo maneja cajas y `VideoAnnotationCanvas` tiene su propio borrado con Supr; las rutas de máscara que usan el store de imagen no se alcanzan desde ahí.
- **Bordes suavizados de las máscaras.** `export/unet_masks.rs` umbraliza el alfa (`> 128`), así que el antialiasing del pincel no llega a la exportación.
- **Nombres `Point N` de los landmarks.** Son el identificador de columna de la exportación CSV; traducirlos rompería los datos existentes. Se renumeran al eliminar un punto.

## Sin arreglar, y por qué

1. **Las máscaras se guardan como PNG en base64 dentro de `project.json`** y se regenera un bitmap a resolución completa en cada frame mientras se pinta. Sacarlas a archivos es un cambio de formato de almacenamiento, con migración; no es un arreglo que deba hacerse sin decidirlo.
2. **`AnnotationCanvas.tsx` sigue siendo un componente de unas 2.100 líneas.** Partirlo (capa de anotaciones, capa de borradores, hooks de zoom y teclado) es una refactorización grande que no conviene hacer sin poder probar la app.
3. **La rueda acerca al girar hacia abajo.** Es lo contrario de la convención habitual, pero puede ser intencional; no se cambió.
4. **Las etiquetas y el borde punteado de las cajas de IA no siguen a la anotación mientras se arrastra.** Se recolocan al soltar. Cosmético.
5. **Solapes entre máscaras de clases distintas.** Cada clase es un PNG independiente y pintar una clase no borra la otra; queda por decidir qué clase debe ganar en la exportación.

## Qué probar a mano

1. Cada herramienta: dibujar, mover puntos, quitar el último, cerrar, cancelar, pasar a pan y volver.
2. Seleccionar una anotación guardada de cada tipo y editarla; deshacer con Ctrl+Z.
3. Cajas: arrastrar y redimensionar contra los bordes de la imagen; dibujar con zoom alto un objeto de 2–3 píxeles.
4. Cambiar de imagen con un polígono a medias (3 o más puntos: debe guardarse; menos: aviso) y con una máscara recién pintada.
5. Zoom con rueda y botones, paneo con botón central hasta los bordes, redimensionar la ventana.
6. Sesión P2P con un ítem no asignado: no debe dejar dibujar.
7. Modo vídeo: mover y redimensionar cajas, Supr.
