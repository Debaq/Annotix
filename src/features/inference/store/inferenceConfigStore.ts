import { create } from 'zustand';
import { persist } from 'zustand/middleware';

interface InferenceConfigState {
  confidence: number;
  iouThreshold: number;
  device: string;
  setConfidence: (value: number) => void;
  setIouThreshold: (value: number) => void;
  setDevice: (value: string) => void;
}

/**
 * Umbrales y dispositivo de inferencia. Una sola fuente para el panel, el botón
 * rápido del canvas y la inferencia por lotes de la galería: antes cada uno
 * llevaba sus valores fijos y el panel no afectaba a los otros dos.
 */
export const useInferenceConfigStore = create<InferenceConfigState>()(
  persist(
    (set) => ({
      confidence: 0.25,
      iouThreshold: 0.45,
      device: 'cpu',
      setConfidence: (confidence) => set({ confidence }),
      setIouThreshold: (iouThreshold) => set({ iouThreshold }),
      setDevice: (device) => set({ device }),
    }),
    { name: 'annotix-inference-config' },
  ),
);
