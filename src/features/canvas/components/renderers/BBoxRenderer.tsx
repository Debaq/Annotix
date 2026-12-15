import { Rect } from 'react-konva';
import type { KonvaEventObject } from 'konva/lib/Node';
import type { BBoxData } from '@/lib/db';

interface BBoxRendererProps {
  id?: string;
  data: BBoxData;
  scale: number;
  imageOffset: { x: number; y: number };
  color: string;
  isSelected?: boolean;
  draggable?: boolean;
  listening?: boolean;
  onClick?: (e?: KonvaEventObject<MouseEvent>) => void;
  onDragEnd?: (e: KonvaEventObject<DragEvent>) => void;
  onTransformEnd?: (e: KonvaEventObject<Event>) => void;
}

export function BBoxRenderer({
  id,
  data,
  scale,
  imageOffset,
  color,
  isSelected: _isSelected = false,
  draggable = false,
  listening = true,
  onClick,
  onDragEnd,
  onTransformEnd,
}: BBoxRendererProps) {
  return (
    <Rect
      id={id}
      x={data.x * scale + imageOffset.x}
      y={data.y * scale + imageOffset.y}
      width={data.width * scale}
      height={data.height * scale}
      fill={color + '20'}
      stroke={color}
      strokeWidth={2}
      strokeScaleEnabled={false}
      draggable={draggable}
      listening={listening}
      onClick={onClick}
      onDragEnd={onDragEnd}
      onTransformEnd={onTransformEnd}
    />
  );
}
