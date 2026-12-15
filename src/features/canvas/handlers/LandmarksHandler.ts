import type { BaseHandler, MouseEventData, Point } from '../types/handlers';
import type { Annotation, LandmarksData } from '@/lib/db';
import { clampPoint, type ImageBounds } from '../utils/bounds';

interface LandmarkData extends Point {
  name: string;
}

/**
 * Landmarks en curso. Igual que el polígono, el borrador vive aquí y avisa al
 * canvas de cada cambio para que lo repinte.
 */
export class LandmarksHandler implements BaseHandler {
  private landmarks: LandmarkData[] = [];
  private bounds: ImageBounds | null = null;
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

  setBounds(width: number, height: number): void {
    this.bounds = { width, height };
  }

  /**
   * El nombre es el identificador de la columna en la exportación CSV: se
   * renumera al quitar un punto para que siga siendo `Point 1..N`.
   */
  private rename(): void {
    this.landmarks = this.landmarks.map((lm, i) => ({ ...lm, name: `Point ${i + 1}` }));
  }

  onMouseDown(event: MouseEventData): void {
    if (this.activeClassId === null) return;

    const point = clampPoint({ x: event.imageX, y: event.imageY }, this.bounds);
    this.landmarks.push({ ...point, name: `Point ${this.landmarks.length + 1}` });
    this.onChange?.();
  }

  onMouseMove(_event: MouseEventData): void {
    // Los puntos se mueven arrastrándolos (lo gestiona el renderer del borrador)
  }

  onMouseUp(_event: MouseEventData): void {
    // Los landmarks se agregan en mouse down
  }

  movePoint(index: number, point: Point): void {
    const current = this.landmarks[index];
    if (!current) return;
    this.landmarks[index] = { ...current, ...clampPoint(point, this.bounds) };
    this.onChange?.();
  }

  removePoint(index: number): void {
    if (index < 0 || index >= this.landmarks.length) return;
    this.landmarks.splice(index, 1);
    this.rename();
    this.onChange?.();
  }

  removeLastPoint(): void {
    this.removePoint(this.landmarks.length - 1);
  }

  canFinish(): boolean {
    return this.landmarks.length > 0 && this.activeClassId !== null;
  }

  async finish(): Promise<void> {
    if (!this.canFinish() || this.activeClassId === null) return;

    const data: LandmarksData = { points: this.landmarks };
    const annotation: Annotation = {
      id: crypto.randomUUID(),
      type: 'landmarks',
      classId: this.activeClassId,
      data,
    };

    this.landmarks = [];
    this.onChange?.();
    this.onAddAnnotation(annotation);
  }

  cancel(): void {
    this.reset();
  }

  isActive(): boolean {
    return this.landmarks.length > 0;
  }

  getLandmarks(): LandmarkData[] {
    return this.landmarks;
  }

  reset(): void {
    if (this.landmarks.length === 0) return;
    this.landmarks = [];
    this.onChange?.();
  }
}
