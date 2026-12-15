import { useEffect, useState } from 'react';
import { Group, Circle } from 'react-konva';
import type { KonvaEventObject } from 'konva/lib/Node';
import type { LandmarksData } from '@/lib/db';
import type { ImageBounds } from '../../utils/bounds';
import { nodeToImage, setStageCursor, toCanvas } from './pointHandles';

type Landmark = LandmarksData['points'][number];

interface LandmarksRendererProps {
  id?: string;
  data: LandmarksData;
  scale: number;
  imageOffset: { x: number; y: number };
  color: string;
  isSelected?: boolean;
  listening?: boolean;
  /** Deja mover los puntos y quitarlos con clic derecho. */
  editable?: boolean;
  stageScale?: number;
  bounds?: ImageBounds;
  onClick?: (e?: KonvaEventObject<MouseEvent>) => void;
  onPointsChange?: (points: Landmark[]) => void;
}

export function LandmarksRenderer({
  id,
  data,
  scale,
  imageOffset,
  color,
  isSelected = false,
  listening = true,
  editable = false,
  stageScale = 1,
  bounds,
  onClick,
  onPointsChange,
}: LandmarksRendererProps) {
  const [override, setOverride] = useState<Landmark[] | null>(null);

  useEffect(() => {
    setOverride(null);
  }, [data.points, isSelected]);

  const pts = override ?? data.points;
  const mapping = { scale, imageOffset, bounds };
  const unit = 1 / stageScale;

  const commit = (next: Landmark[]) => {
    setOverride(next);
    onPointsChange?.(next);
  };

  return (
    <Group id={id} listening={listening} onClick={onClick}>
      {pts.map((lm, idx) => {
        const pos = toCanvas(lm, mapping);
        return (
          <Circle
            key={`lm-${idx}`}
            x={pos.x}
            y={pos.y}
            radius={(isSelected ? 6 : 5) * unit}
            fill={editable ? 'white' : color}
            stroke={editable ? color : 'white'}
            strokeWidth={2 * unit}
            hitStrokeWidth={10 * unit}
            draggable={editable}
            onMouseEnter={editable ? (e) => setStageCursor(e, 'move') : undefined}
            onMouseLeave={editable ? (e) => setStageCursor(e, 'default') : undefined}
            onContextMenu={editable ? (e) => {
              e.evt.preventDefault();
              e.cancelBubble = true;
              // El último punto no se quita: para eso se borra la anotación.
              if (pts.length <= 1) return;
              setStageCursor(e, 'default');
              commit(pts.filter((_, i) => i !== idx).map((p, i) => ({ ...p, name: `Point ${i + 1}` })));
            } : undefined}
            onDragStart={(e) => { e.cancelBubble = true; }}
            onDragMove={(e) => {
              e.cancelBubble = true;
              const point = nodeToImage(e.target, mapping);
              setOverride(pts.map((p, i) => (i === idx ? { ...p, ...point } : p)));
            }}
            onDragEnd={(e) => {
              e.cancelBubble = true;
              const point = nodeToImage(e.target, mapping);
              commit(pts.map((p, i) => (i === idx ? { ...p, ...point } : p)));
            }}
          />
        );
      })}
    </Group>
  );
}
