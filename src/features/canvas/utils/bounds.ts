import type { Point } from '../types/handlers';

export interface ImageBounds {
  width: number;
  height: number;
}

/** Deja el punto dentro de la imagen. Sin límites conocidos lo devuelve igual. */
export function clampPoint<T extends Point>(p: T, bounds: ImageBounds | null | undefined): T {
  if (!bounds) return p;
  return {
    ...p,
    x: Math.max(0, Math.min(bounds.width, p.x)),
    y: Math.max(0, Math.min(bounds.height, p.y)),
  };
}

/** Esquina superior izquierda de un conjunto de puntos (ancla de la etiqueta). */
export function topLeft(points: Point[]): Point {
  if (points.length === 0) return { x: 0, y: 0 };
  let x = Infinity;
  let y = Infinity;
  for (const p of points) {
    if (p.x < x) x = p.x;
    if (p.y < y) y = p.y;
  }
  return { x, y };
}
