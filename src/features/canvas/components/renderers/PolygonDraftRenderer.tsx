import { Group, Line, Circle } from 'react-konva';
import type Konva from 'konva';
import type { KonvaEventObject } from 'konva/lib/Node';

type Pt = { x: number; y: number };

interface PolygonDraftRendererProps {
  points: Pt[];
  /** Posición del cursor en la imagen: dibuja el tramo que se añadiría. */
  cursor: Pt | null;
  scale: number;
  imageOffset: { x: number; y: number };
  stageScale: number;
  color: string;
  /** Con otra herramienta activa (pan) el borrador se ve pero no se toca. */
  interactive: boolean;
  canClose: boolean;
  /** `false` para puntos sueltos (landmarks): sin aristas ni cierre. */
  linked?: boolean;
  /** Tamaño de la imagen; los vértices no pueden salirse de ella. */
  bounds?: { width: number; height: number };
  onMovePoint: (index: number, point: Pt) => void;
  onRemovePoint: (index: number) => void;
  onClose: () => void;
}

function setCursor(e: KonvaEventObject<MouseEvent>, cursor: string) {
  const container = e.target.getStage()?.container();
  if (container) container.style.cursor = cursor;
}

/** Polígono a medio dibujar: vértices movibles y eliminables antes de cerrarlo. */
export function PolygonDraftRenderer({
  points,
  cursor,
  scale,
  imageOffset,
  stageScale,
  color,
  interactive,
  canClose,
  linked = true,
  bounds,
  onMovePoint,
  onRemovePoint,
  onClose,
}: PolygonDraftRendererProps) {
  if (points.length === 0) return null;

  const toCanvas = (p: Pt) => ({
    x: p.x * scale + imageOffset.x,
    y: p.y * scale + imageOffset.y,
  });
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

  const flat = points.flatMap((p) => {
    const c = toCanvas(p);
    return [c.x, c.y];
  });
  const first = toCanvas(points[0]);
  const last = toCanvas(points[points.length - 1]);
  const cursorPos = interactive && cursor ? toCanvas(cursor) : null;
  const handleSize = 1 / stageScale;

  return (
    <Group listening={interactive}>
      {/* Relleno de lo que quedaría al cerrar */}
      {linked && points.length >= 3 && (
        <Line points={flat} closed fill={color + '20'} listening={false} />
      )}

      {linked && points.length >= 2 && (
        <Line points={flat} stroke={color} strokeWidth={2 * handleSize} listening={false} />
      )}

      {/* Tramo hasta el cursor y cierre hacia el primer punto */}
      {linked && cursorPos && (
        <Line
          points={[last.x, last.y, cursorPos.x, cursorPos.y]}
          stroke={color}
          strokeWidth={2 * handleSize}
          dash={[6 * handleSize, 4 * handleSize]}
          listening={false}
        />
      )}
      {linked && points.length >= 2 && (
        <Line
          points={[
            ...(cursorPos ? [cursorPos.x, cursorPos.y] : [last.x, last.y]),
            first.x,
            first.y,
          ]}
          stroke={color}
          strokeWidth={1 * handleSize}
          opacity={0.6}
          dash={[4 * handleSize, 4 * handleSize]}
          listening={false}
        />
      )}

      {points.map((p, i) => {
        const pos = toCanvas(p);
        const closes = linked && i === 0 && canClose;
        return (
          <Circle
            key={`draft-${i}`}
            x={pos.x}
            y={pos.y}
            radius={(closes ? 8 : 6) * handleSize}
            fill={closes ? color : 'white'}
            stroke={closes ? 'white' : color}
            strokeWidth={2 * handleSize}
            hitStrokeWidth={10 * handleSize}
            draggable={interactive}
            onMouseEnter={(e) => setCursor(e, closes ? 'pointer' : 'move')}
            onMouseLeave={(e) => setCursor(e, 'default')}
            onClick={(e) => {
              e.cancelBubble = true;
              if (e.evt.button === 0 && closes) {
                setCursor(e, 'default');
                onClose();
              }
            }}
            onContextMenu={(e) => {
              e.evt.preventDefault();
              e.cancelBubble = true;
              setCursor(e, 'default');
              onRemovePoint(i);
            }}
            onDragStart={(e) => { e.cancelBubble = true; }}
            onDragMove={(e) => {
              e.cancelBubble = true;
              onMovePoint(i, nodeToImage(e.target));
            }}
            onDragEnd={(e) => {
              e.cancelBubble = true;
              onMovePoint(i, nodeToImage(e.target));
            }}
          />
        );
      })}
    </Group>
  );
}
