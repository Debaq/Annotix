import { useEffect } from 'react';
import { useUIStore } from '../store/uiStore';

/**
 * Mantiene `activeClassId` apuntando a una clase que existe en el proyecto.
 * Solo cae a la primera clase si no hay ninguna activa o la activa ya no existe
 * (p. ej. se borró la última). Antes ProjectView la reiniciaba en cada recarga
 * del proyecto, pisando la clase elegida, y ImageView/VideoView solo
 * inicializaban si era `null`, dejando ids obsoletos tras editar clases.
 */
export function useValidActiveClass(classes: { id: number }[] | undefined) {
  const activeClassId = useUIStore((s) => s.activeClassId);
  const setActiveClassId = useUIStore((s) => s.setActiveClassId);

  useEffect(() => {
    if (!classes || classes.length === 0) return;
    if (activeClassId === null || !classes.some((c) => c.id === activeClassId)) {
      setActiveClassId(classes[0].id);
    }
  }, [classes, activeClassId, setActiveClassId]);
}
