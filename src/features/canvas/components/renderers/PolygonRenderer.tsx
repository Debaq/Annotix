import { useEffect, useState } from 'react';
import { Group, Line, Circle } from 'react-konva';
import type Konva from 'konva';
import type { KonvaEventObject } from 'konva/lib/Node';
import type { PolygonData } from '@/lib/db';

type Pt = { x: number; y: number };

const MIN_POINTS = 3;

interface PolygonRendererProps {
  id?: string;
  data: PolygonData;
  scale: number;
  imageOffset: { x: number; y: number };
  color: string;
  isSelected?: boolean;
  draggable?: boolean;
  listening?: boolean;
  /** Muestra los vértices y deja moverlos, insertarlos y eliminarlos. */
  editable?: boolean;
  /** Zoom del stage: los tiradores mantienen su tamaño en pantalla. */
  stageScale?: number;
  /** Tamaño de la imagen; los vértices no pueden salirse de ella. */
  bounds?: { width: number; height: number };
  onClick?: (e?: KonvaEventObject<MouseEvent>) => void;
  /** Se llama una vez al terminar cada edición (mover, insertar, eliminar). */
  onPointsChange?: (points: Pt[]) => void;
}

function setCursor(e: KonvaEventObject<MouseEvent>, cursor: string) {
  const container = e.target.getStage()?.container();
  if (container) container.style.cursor = cursor;
}

export function PolygonRenderer({
  id,
  data,
  scale,
  imageOffset,
  color,
  isSelected = false,
  draggable = false,
  listening = true,
  editable = false,
  stageScale = 1,
  bounds,
  onClick,
  onPointsChange,
}: PolygonRendererProps) {
  // Puntos mientras dura una edición y hasta que el store devuelve los nuevos;
  // sin esto el polígono saltaría un instante a su forma anterior.
  const [override, setOverride] = useState<Pt[] | null>(null);
  // Punto intermedio que se está arrastrando para insertar un vértice.
  const [midDrag, setMidDrag] = useState<{ edge: number; x: number; y: number } | null>(null);

  useEffect(() => {
    setOverride(null);
    setMidDrag(null);
  }, [data.points, isSelected]);

  const pts = override ?? data.points;
  const linePts = midDrag
    ? [...pts.slice(0, midDrag.edge + 1), { x: midDrag.x, y: midDrag.y }, ...pts.slice(midDrag.edge + 1)]
    : pts;

  const toCanvas = (p: Pt) => ({
    x: p.x * scale + imageOffset.x,
    y: p.y * scale + imageOffset.y,
  });

  /** Posición del nodo en coordenadas de imagen, ya dentro de la imagen. */
  const nodeToImage = (node: Konva.Node): Pt => {
    let x = (node.x() - imageOffset.x) / scale;
    let y = (node.y() - imageOffset.y) / scale;
    if (bounds) {
      x = Math.max(0, Math.min(bounds.width, x));
      y = Math.max(0, Math.min(bounds.height, y));
      node.position(toCanvas({ x, y }));
    }
    return { x, y };
  };

  const commit = (next: Pt[]) => {
    setOverride(next);
    onPointsChange?.(next);
  };

  const removeVertex = (index: number) => {
    if (pts.length <= MIN_POINTS) return;
    commit(pts.filter((_, i) => i !== index));
  };

  const handleSize = 1 / stageScale;

  return (
    <Group
      id={id}
      draggable={draggable}
      listening={listening}
      onClick={onClick}
      onDragEnd={(e) => {
        // Los arrastres de los vértices burbujean hasta aquí: sólo cuenta el del grupo.
        if (e.target !== e.currentTarget) return;
        const group = e.target;
        const dx = group.x() / scale;
        const dy = group.y() / scale;
        group.position({ x: 0, y: 0 });
        if (dx === 0 && dy === 0) return;
        commit(pts.map((p) => ({ x: p.x + dx, y: p.y + dy })));
      }}
    >
      <Line
        points={linePts.flatMap((p) => [p.x * scale + imageOffset.x, p.y * scale + imageOffset.y])}
        fill={color + (isSelected ? '33' : '20')}
        stroke={color}
        strokeWidth={isSelected ? 3 : 2}
        strokeScaleEnabled={false}
        closed={true}
      />

      {editable && pts.map((p, i) => {
        // Puntos intermedios: arrastrar o hacer clic inserta un vértice en la arista.
        const next = pts[(i + 1) % pts.length];
        const dragging = midDrag?.edge === i;
        const pos = dragging
          ? toCanvas(midDrag)
          : toCanvas({ x: (p.x + next.x) / 2, y: (p.y + next.y) / 2 });
        return (
          <Circle
            key={`mid-${i}`}
            x={pos.x}
            y={pos.y}
            radius={4 * handleSize}
            fill={color}
            stroke="white"
            strokeWidth={1 * handleSize}
            opacity={dragging ? 1 : 0.6}
            hitStrokeWidth={8 * handleSize}
            draggable
            onMouseEnter={(e) => setCursor(e, 'copy')}
            onMouseLeave={(e) => setCursor(e, 'default')}
            onClick={(e) => {
              e.cancelBubble = true;
              if (e.evt.button !== 0) return;
              commit([
                ...pts.slice(0, i + 1),
                { x: (p.x + next.x) / 2, y: (p.y + next.y) / 2 },
                ...pts.slice(i + 1),
              ]);
            }}
            onDragStart={(e) => {
              e.cancelBubble = true;
              setMidDrag({ edge: i, ...nodeToImage(e.target) });
            }}
            onDragMove={(e) => {
              e.cancelBubble = true;
              setMidDrag({ edge: i, ...nodeToImage(e.target) });
            }}
            onDragEnd={(e) => {
              e.cancelBubble = true;
              const point = nodeToImage(e.target);
              setMidDrag(null);
              commit([...pts.slice(0, i + 1), point, ...pts.slice(i + 1)]);
            }}
          />
        );
      })}

      {editable && pts.map((p, i) => {
        const pos = toCanvas(p);
        return (
          <Circle
            key={`vertex-${i}`}
            x={pos.x}
            y={pos.y}
            radius={6 * handleSize}
            fill="white"
            stroke={color}
            strokeWidth={2 * handleSize}
            hitStrokeWidth={10 * handleSize}
            draggable
            onMouseEnter={(e) => setCursor(e, 'move')}
            onMouseLeave={(e) => setCursor(e, 'default')}
            onClick={(e) => { e.cancelBubble = true; }}
            onDblClick={(e) => {
              e.cancelBubble = true;
              removeVertex(i);
            }}
            onContextMenu={(e) => {
              e.evt.preventDefault();
              e.cancelBubble = true;
              removeVertex(i);
            }}
            onDragStart={(e) => { e.cancelBubble = true; }}
            onDragMove={(e) => {
              e.cancelBubble = true;
              const point = nodeToImage(e.target);
              setOverride(pts.map((q, j) => (j === i ? point : q)));
            }}
            onDragEnd={(e) => {
              e.cancelBubble = true;
              const point = nodeToImage(e.target);
              commit(pts.map((q, j) => (j === i ? point : q)));
            }}
          />
        );
      })}
    </Group>
  );
}
