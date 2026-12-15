import type { BaseHandler, MouseEventData, DrawingState, RectDrawingData, TransformedBox } from '../types/handlers';
import type { Annotation, BBoxData } from '@/lib/db';
import { clampPoint, type ImageBounds } from '../utils/bounds';

export class BBoxHandler implements BaseHandler {
  private drawingState: DrawingState<RectDrawingData> = {
    isDrawing: false,
    data: null,
  };
  private onDrawingDataUpdate: ((data: RectDrawingData | null) => void) | null = null;
  private bounds: ImageBounds | null = null;
  private minSize = 5;

  constructor(
    private activeClassId: number | null,
    private onAddAnnotation: (annotation: Annotation) => void
  ) {}

  setDrawingDataUpdateCallback(callback: (data: RectDrawingData | null) => void): void {
    this.onDrawingDataUpdate = callback;
  }

  updateActiveClassId(classId: number | null): void {
    this.activeClassId = classId;
  }

  updateAddAnnotationCallback(callback: (annotation: Annotation) => void): void {
    this.onAddAnnotation = callback;
  }

  /** Tamaño de la imagen: la caja no puede salirse de ella. */
  setBounds(width: number, height: number): void {
    this.bounds = { width, height };
  }

  /** Lado mínimo en píxeles de imagen; el canvas lo ajusta según el zoom. */
  setMinSize(size: number): void {
    this.minSize = size;
  }

  onMouseDown(event: MouseEventData): void {
    if (this.activeClassId === null) return;

    const start = clampPoint({ x: event.imageX, y: event.imageY }, this.bounds);
    this.drawingState = {
      isDrawing: true,
      data: { startX: start.x, startY: start.y, width: 0, height: 0 },
    };
  }

  onMouseMove(event: MouseEventData): void {
    if (!this.drawingState.isDrawing || !this.drawingState.data) return;

    const end = clampPoint({ x: event.imageX, y: event.imageY }, this.bounds);
    this.drawingState.data = {
      ...this.drawingState.data,
      width: end.x - this.drawingState.data.startX,
      height: end.y - this.drawingState.data.startY,
    };

    this.onDrawingDataUpdate?.(this.drawingState.data);
  }

  onMouseUp(_event?: MouseEventData): void {
    if (!this.drawingState.isDrawing || !this.drawingState.data || this.activeClassId === null) {
      this.drawingState.isDrawing = false;
      this.onDrawingDataUpdate?.(null);
      return;
    }

    const { startX, startY, width, height } = this.drawingState.data;

    const normalizedBbox: BBoxData = {
      x: width < 0 ? startX + width : startX,
      y: height < 0 ? startY + height : startY,
      width: Math.abs(width),
      height: Math.abs(height),
    };

    if (normalizedBbox.width > this.minSize && normalizedBbox.height > this.minSize) {
      this.onAddAnnotation({
        id: crypto.randomUUID(),
        type: 'bbox',
        classId: this.activeClassId,
        data: normalizedBbox,
      });
    }

    this.drawingState = { isDrawing: false, data: null };
    this.onDrawingDataUpdate?.(null);
  }

  onAnnotationDragEnd(_annotationId: string, _data: { x: number; y: number; width: number; height: number }): void {
    // Handled by canvas
  }

  onAnnotationTransform(_annotationId: string, _data: TransformedBox): void {
    // Handled by canvas
  }

  isActive(): boolean {
    return this.drawingState.isDrawing;
  }

  getDrawingData(): RectDrawingData | null {
    return this.drawingState.data;
  }

  reset(): void {
    this.drawingState = { isDrawing: false, data: null };
  }

  finish(): void {
    // BBox finishes on mouse up, no action needed
  }

  cancel(): void {
    this.reset();
  }
}
