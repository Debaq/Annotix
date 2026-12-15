import type Konva from 'konva';
import type { KonvaEventObject } from 'konva/lib/Node';
import type { ImageBounds } from '../../utils/bounds';

export interface CanvasMapping {
  scale: number;
  imageOffset: { x: number; y: number };
  bounds?: ImageBounds;
}

export function toCanvas(p: { x: number; y: number }, m: CanvasMapping) {
  return { x: p.x * m.scale + m.imageOffset.x, y: p.y * m.scale + m.imageOffset.y };
}

/**
 * Posición de un tirador en coordenadas de imagen. Si se sale de la imagen lo
 * devuelve al borde y recoloca el nodo, para que no se separe del cursor.
 */
export function nodeToImage(node: Konva.Node, m: CanvasMapping) {
  let x = (node.x() - m.imageOffset.x) / m.scale;
  let y = (node.y() - m.imageOffset.y) / m.scale;
  if (m.bounds) {
    x = Math.max(0, Math.min(m.bounds.width, x));
    y = Math.max(0, Math.min(m.bounds.height, y));
    node.position(toCanvas({ x, y }, m));
  }
  return { x, y };
}

export function setStageCursor(e: KonvaEventObject<MouseEvent>, cursor: string) {
  const container = e.target.getStage()?.container();
  if (container) container.style.cursor = cursor;
}
