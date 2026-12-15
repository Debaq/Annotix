import { useRef } from 'react';
import { useImages } from './useImages';
import { useUIStore } from '../../core/store/uiStore';

export function useImageNavigation() {
  const { images } = useImages();
  const { currentImageId, setCurrentImageId } = useUIStore();

  const currentIndex = images.findIndex((img) => img.id === currentImageId);
  const total = images.length;

  // Con un filtro activo (p. ej. «sin anotar») la imagen actual desaparece de la
  // lista al anotarla y `currentIndex` pasa a -1: «anterior» se deshabilitaba y
  // «siguiente» saltaba a la primera. Se recuerda su último puesto para navegar
  // a sus vecinas reales.
  const ultimaPosicion = useRef<{ id: string | null; index: number }>({ id: null, index: -1 });
  if (currentIndex >= 0) {
    ultimaPosicion.current = { id: currentImageId, index: currentIndex };
  }
  const oculta =
    currentIndex < 0 &&
    ultimaPosicion.current.id === currentImageId &&
    ultimaPosicion.current.index >= 0;
  // Posición de referencia: la imagen real, o el hueco que dejó al ocultarse.
  // Al desaparecer, la siguiente ocupa su mismo índice.
  const hueco = oculta ? Math.min(ultimaPosicion.current.index, total) : -1;

  const prevIdx = currentIndex >= 0 ? currentIndex - 1 : oculta ? hueco - 1 : -1;
  const nextIdx = currentIndex >= 0 ? currentIndex + 1 : oculta ? hueco : -1;

  const canNavigatePrevious = prevIdx >= 0 && prevIdx < total;
  const canNavigateNext = nextIdx >= 0 && nextIdx < total;

  const navigatePrevious = () => {
    if (canNavigatePrevious) {
      setCurrentImageId(images[prevIdx].id!);
    }
  };

  const navigateNext = () => {
    if (canNavigateNext) {
      setCurrentImageId(images[nextIdx].id!);
    }
  };

  return {
    currentIndex,
    total,
    canNavigatePrevious,
    canNavigateNext,
    navigatePrevious,
    navigateNext,
  };
}
