import { useEffect, useState } from 'react';
import { Group, Line, Circle } from 'react-konva';
import type { KonvaEventObject } from 'konva/lib/Node';
import type { KeypointsData } from '@/lib/db';
import { skeletonPresets } from '../../data/skeletonPresets';
import type { ImageBounds } from '../../utils/bounds';
import { nodeToImage, setStageCursor, toCanvas } from './pointHandles';

type Keypoint = KeypointsData['points'][number];

interface KeypointsRendererProps {
  id?: string;
  data: KeypointsData;
  scale: number;
  imageOffset: { x: number; y: number };
  color: string;
  isSelected?: boolean;
  listening?: boolean;
  /** Deja mover los puntos; el clic derecho los marca como ocultos o visibles. */
  editable?: boolean;
  stageScale?: number;
  bounds?: ImageBounds;
  onClick?: (e?: KonvaEventObject<MouseEvent>) => void;
  onPointsChange?: (points: Keypoint[]) => void;
}

export function KeypointsRenderer({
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
}: KeypointsRendererProps) {
  const [override, setOverride] = useState<Keypoint[] | null>(null);

  useEffect(() => {
    setOverride(null);
  }, [data.points, isSelected]);

  // Un esqueleto que no está entre los presets (importado, o de un modelo con
  // otro número de puntos) se dibuja igual, solo que sin conexiones. Antes la
  // anotación entera quedaba invisible.
  const preset = skeletonPresets[data.skeletonType] ?? { connections: [] as [number, number][] };

  const pts = override ?? data.points;
  const mapping = { scale, imageOffset, bounds };
  const unit = 1 / stageScale;

  const commit = (next: Keypoint[]) => {
    setOverride(next);
    onPointsChange?.(next);
  };

  return (
    <Group id={id} listening={listening} onClick={onClick}>
      {preset.connections.map(([startIdx, endIdx], connIdx) => {
        const start = pts[startIdx];
        const end = pts[endIdx];
        if (!start || !end || !start.visible || !end.visible) return null;
        const a = toCanvas(start, mapping);
        const b = toCanvas(end, mapping);

        return (
          <Line
            key={`conn-${connIdx}`}
            points={[a.x, a.y, b.x, b.y]}
            stroke={color}
            strokeWidth={(isSelected ? 3 : 2) * unit}
          />
        );
      })}

      {pts.map((kp, idx) => {
        // Los puntos ocultos sólo se pintan al editar, para poder recuperarlos.
        if (!kp.visible && !editable) return null;
        const pos = toCanvas(kp, mapping);

        return (
          <Circle
            key={`kp-${idx}`}
            x={pos.x}
            y={pos.y}
            radius={(isSelected ? 6 : 5) * unit}
            fill={!kp.visible ? 'transparent' : editable ? 'white' : color}
            stroke={!kp.visible ? '#999999' : editable ? color : 'white'}
            strokeWidth={(isSelected ? 3 : 2) * unit}
            dash={kp.visible ? undefined : [3 * unit, 3 * unit]}
            hitStrokeWidth={10 * unit}
            draggable={editable}
            onMouseEnter={editable ? (e) => setStageCursor(e, 'move') : undefined}
            onMouseLeave={editable ? (e) => setStageCursor(e, 'default') : undefined}
            onContextMenu={editable ? (e) => {
              e.evt.preventDefault();
              e.cancelBubble = true;
              // El esqueleto va por índice: un punto no se borra, se oculta.
              commit(pts.map((p, i) => (i === idx ? { ...p, visible: !p.visible } : p)));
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
