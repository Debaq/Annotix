/**
 * Aviso previo al cambio de imagen. El canvas se apunta aquí para guardar lo
 * que tenga a medias (máscara, polígono, landmarks, keypoints) mientras la
 * imagen actual todavía es la suya; después del cambio ya no puede hacerlo.
 */
const listeners = new Set<() => void>();

export function onBeforeImageChange(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function runBeforeImageChange(): void {
  for (const listener of listeners) {
    try {
      listener();
    } catch (error) {
      console.error('[beforeImageChange] listener falló:', error);
    }
  }
}
