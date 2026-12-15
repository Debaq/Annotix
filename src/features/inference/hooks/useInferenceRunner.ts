import { useState, useCallback, useEffect, useRef } from 'react';
import { listen } from '@tauri-apps/api/event';
import { inferenceService } from '../services/inferenceService';
import { studyLog } from '../../study/studyLog';
import type {
  InferenceConfig,
  InferenceProgressEvent,
  InferenceResultEvent,
  InferenceErrorEvent,
  InferenceCompletedEvent,
} from '../types';

interface UseInferenceRunnerResult {
  running: boolean;
  jobId: string | null;
  progress: InferenceProgressEvent | null;
  lastError: string | null;
  startSingle: (projectId: string, modelId: string, imageId: string, config: InferenceConfig) => Promise<void>;
  startBatch: (projectId: string, modelId: string, imageIds: string[], config: InferenceConfig) => Promise<void>;
  cancel: () => Promise<void>;
}

export function useInferenceRunner(
  onResult?: (event: InferenceResultEvent) => void,
  onCompleted?: (event: InferenceCompletedEvent) => void,
  onError?: (event: InferenceErrorEvent) => void,
): UseInferenceRunnerResult {
  const [running, setRunning] = useState(false);
  const [jobId, setJobId] = useState<string | null>(null);
  const [progress, setProgress] = useState<InferenceProgressEvent | null>(null);
  const [lastError, setLastError] = useState<string | null>(null);

  // Refs para callbacks para evitar re-suscripciones
  const onResultRef = useRef(onResult);
  const onCompletedRef = useRef(onCompleted);
  const onErrorRef = useRef(onError);
  onResultRef.current = onResult;
  onCompletedRef.current = onCompleted;
  onErrorRef.current = onError;

  // Los eventos de inferencia son globales: también llegan los de un lote de
  // la galería o de un trabajo anterior. Solo se atienden los del trabajo
  // propio. El hilo puede emitir antes de que `invoke` devuelva el id, así que
  // mientras se arranca los eventos se guardan y se reproducen al conocerlo.
  type Pendiente = { kind: 'progress' | 'result' | 'completed' | 'error'; payload: { jobId: string } };
  const jobIdRef = useRef<string | null>(null);
  const arrancandoRef = useRef(false);
  const colaRef = useRef<Pendiente[]>([]);
  // Inicio de una inferencia de una sola imagen, para medir la propuesta
  // asistida de extremo a extremo (lo que el usuario espera).
  const inicioUnicaRef = useRef<number | null>(null);

  const atender = useCallback((ev: Pendiente) => {
    switch (ev.kind) {
      case 'progress':
        setProgress(ev.payload as InferenceProgressEvent);
        break;
      case 'result': {
        const p = ev.payload as InferenceResultEvent;
        if (inicioUnicaRef.current !== null) {
          studyLog.emit('assist.propose', {
            n_proposals: p.predictionsCount,
            latency_ms: Math.round(performance.now() - inicioUnicaRef.current),
          });
          inicioUnicaRef.current = null;
        }
        onResultRef.current?.(p);
        break;
      }
      case 'completed':
        jobIdRef.current = null;
        setRunning(false);
        setJobId(null);
        setProgress(null);
        onCompletedRef.current?.(ev.payload as InferenceCompletedEvent);
        break;
      case 'error': {
        const p = ev.payload as InferenceErrorEvent;
        setLastError(p.error);
        onErrorRef.current?.(p);
        // Si es un error general (sin imageId), detener
        if (!p.imageId) {
          jobIdRef.current = null;
          setRunning(false);
          setJobId(null);
        }
        break;
      }
    }
  }, []);

  const recibir = useCallback((ev: Pendiente) => {
    if (jobIdRef.current) {
      if (ev.payload.jobId === jobIdRef.current) atender(ev);
    } else if (arrancandoRef.current) {
      colaRef.current.push(ev);
    }
  }, [atender]);

  // Suscribirse a eventos Tauri
  useEffect(() => {
    const unlisteners = (['progress', 'result', 'completed', 'error'] as const).map((kind) =>
      listen<{ jobId: string }>(`inference:${kind}`, (event) => recibir({ kind, payload: event.payload })),
    );
    return () => {
      unlisteners.forEach((u) => u.then((fn) => fn()));
    };
  }, [recibir]);

  const arrancar = useCallback(async (lanzar: () => Promise<string>, unica: boolean) => {
    inicioUnicaRef.current = unica ? performance.now() : null;
    setRunning(true);
    setLastError(null);
    setProgress(null);
    jobIdRef.current = null;
    arrancandoRef.current = true;
    colaRef.current = [];
    try {
      const id = await lanzar();
      jobIdRef.current = id;
      setJobId(id);
      const cola = colaRef.current;
      colaRef.current = [];
      cola.filter((ev) => ev.payload.jobId === id).forEach(atender);
    } catch (err) {
      setRunning(false);
      setLastError(String(err));
    } finally {
      arrancandoRef.current = false;
    }
  }, [atender]);

  const startSingle = useCallback((
    projectId: string,
    modelId: string,
    imageId: string,
    config: InferenceConfig,
  ) => arrancar(() => inferenceService.runSingleInference(projectId, modelId, imageId, config), true), [arrancar]);

  const startBatch = useCallback((
    projectId: string,
    modelId: string,
    imageIds: string[],
    config: InferenceConfig,
  ) => arrancar(() => inferenceService.startBatchInference(projectId, modelId, imageIds, config), false), [arrancar]);

  const cancel = useCallback(async () => {
    const id = jobIdRef.current;
    if (id) {
      try {
        await inferenceService.cancelInference(id);
      } catch {
        // Ignorar errores al cancelar
      }
    }
    jobIdRef.current = null;
    setRunning(false);
    setJobId(null);
    setProgress(null);
  }, []);

  return {
    running,
    jobId,
    progress,
    lastError,
    startSingle,
    startBatch,
    cancel,
  };
}
