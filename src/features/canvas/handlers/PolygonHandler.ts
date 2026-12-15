import type { BaseHandler, MouseEventData, Point } from '../types/handlers';
import type { Annotation, PolygonData } from '@/lib/db';

export const POLYGON_MIN_POINTS = 3;

/**
 * Polígono en curso de dibujo. Los puntos viven aquí hasta cerrarlo; el canvas
 * se entera de cada cambio por `setChangeCallback` y vuelve a pintar el
 * borrador, que sigue vivo aunque se cambie a la herramienta de pan.
 */
export class PolygonHandler implements BaseHandler {
  private points: Point[] = [];
  private cursor: Point | null = null;
  private bounds: { width: number; height: number } | null = null;
  private onChange: (() => void) | null = null;

  constructor(
    private activeClassId: number | null,
    private onAddAnnotation: (annotation: Annotation) => void
  ) {}

  updateActiveClassId(classId: number | null): void {
    this.activeClassId = classId;
  }

  updateAddAnnotationCallback(callback: (annotation: Annotation) => void): void {
    this.onAddAnnotation = callback;
  }

  setChangeCallback(callback: (() => void) | null): void {
    this.onChange = callback;
  }

  /** Tamaño de la imagen: los puntos no pueden salirse de ella. */
  setBounds(width: number, height: number): void {
    this.bounds = { width, height };
  }

  private clamp(p: Point): Point {
    if (!this.bounds) return p;
    return {
      x: Math.max(0, Math.min(this.bounds.width, p.x)),
      y: Math.max(0, Math.min(this.bounds.height, p.y)),
    };
  }

  private notify(): void {
    this.onChange?.();
  }

  onMouseDown(event: MouseEventData): void {
    if (this.activeClassId === null) return;

    const point = this.clamp({ x: event.imageX, y: event.imageY });
    this.points.push(point);
    this.cursor = point;
    this.notify();
  }

  onMouseMove(event: MouseEventData): void {
    if (this.points.length === 0) return;
    this.cursor = this.clamp({ x: event.imageX, y: event.imageY });
    this.notify();
  }

  onMouseUp(_event: MouseEventData): void {
    // Los puntos se agregan en mouse down
  }

  movePoint(index: number, point: Point): void {
    if (index < 0 || index >= this.points.length) return;
    this.points[index] = this.clamp(point);
    this.notify();
  }

  removePoint(index: number): void {
    if (index < 0 || index >= this.points.length) return;
    this.points.splice(index, 1);
    if (this.points.length === 0) this.cursor = null;
    this.notify();
  }

  removeLastPoint(): void {
    this.removePoint(this.points.length - 1);
  }

  canFinish(): boolean {
    return this.points.length >= POLYGON_MIN_POINTS && this.activeClassId !== null;
  }

  async finish(): Promise<void> {
    if (!this.canFinish() || this.activeClassId === null) return;

    const polygonData: PolygonData = {
      points: this.points,
      closed: true,
    };

    const annotation: Annotation = {
      id: crypto.randomUUID(),
      type: 'polygon',
      classId: this.activeClassId,
      data: polygonData,
    };

    this.points = [];
    this.cursor = null;
    this.notify();
    this.onAddAnnotation(annotation);
  }

  cancel(): void {
    this.reset();
  }

  isActive(): boolean {
    return this.points.length > 0;
  }

  getPoints(): Point[] {
    return this.points;
  }

  getCursor(): Point | null {
    return this.cursor;
  }

  reset(): void {
    if (this.points.length === 0 && this.cursor === null) return;
    this.points = [];
    this.cursor = null;
    this.notify();
  }
}
