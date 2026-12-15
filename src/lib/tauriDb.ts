/**
 * tauriDb.ts - Puente entre el frontend React y el backend Rust via Tauri invoke()
 * Puente entre el frontend React y el backend Rust via Tauri invoke().
 */
import { invoke } from '@tauri-apps/api/core';
import { listen, UnlistenFn } from '@tauri-apps/api/event';
import type {
  Project,
  ClassDefinition,
  Annotation,
  TimeSeriesAnnotation,
  Video,
  VideoTrack,
  VideoInfo,
  AnnotixImage,
  Audio,
  AudioSegment,
  AudioEvent,
  TtsSentence,
  LlmConfig,
  AmgConfig,
  MaskTarget,
  SamAmgProgress,
  SamEncodeInfo,
  SamMask,
  SamPrediction,
  SamPrompts,
} from './db';

// Re-export el tipo AnnotixImage adaptado para Tauri (sin Blob, con blobPath)
export interface TauriAnnotixImage {
  id?: string;
  projectId: string;
  name: string;
  blobPath: string;
  width: number;
  height: number;
  annotations: Annotation[];
  metadata: {
    uploaded: number;
    annotated?: number;
    status: 'pending' | 'annotated' | 'reviewed';
  };
  /** De dónde salió, cuando salió de un DICOM o un NIfTI. */
  medical?: import('@/features/medical/types').MedicalInfo | null;
  subjectId?: string | null;
}

export interface TauriTimeSeriesRecord {
  id?: string;
  projectId: string;
  name: string;
  /** null en el listado: los datos solo viajan al abrir una serie concreta */
  data: unknown;
  pointCount: number;
  seriesCount: number;
  columns?: string[] | null;
  annotations: TimeSeriesAnnotation[];
  metadata: {
    uploaded: number;
    annotated?: number;
    status: string;
  };
}

export interface StorageInfo {
  usage: number;
  quota: number;
  percentage: number;
}

// ─── Project Commands ────────────────────────────────────────────────────────

export async function createProject(
  name: string,
  projectType: string,
  classes: ClassDefinition[],
  imageFormat?: 'jpg' | 'webp'
): Promise<string> {
  return invoke<string>('create_project', {
    name,
    projectType,
    classes,
    imageFormat: imageFormat ?? 'jpg',
  });
}

export async function setProjectImageFormat(
  projectId: string,
  format: 'jpg' | 'webp'
): Promise<void> {
  return invoke('update_project_image_format', { projectId, format });
}

export type WebpQualityPreset = 'lossless' | 'max' | 'high' | 'balanced' | 'fast';

export async function setProjectWebpPreset(
  projectId: string,
  preset: WebpQualityPreset
): Promise<void> {
  return invoke('update_project_webp_preset', { projectId, preset });
}

export interface ConversionReport {
  converted: number;
  skipped: number;
  failed: string[];
}

export async function convertProjectImages(
  projectId: string,
  targetFormat: 'jpg' | 'webp'
): Promise<ConversionReport> {
  return invoke<ConversionReport>('convert_project_images', {
    projectId,
    targetFormat,
  });
}

export async function getProject(id: string): Promise<Project | null> {
  return invoke<Project | null>('get_project', { id });
}

export async function listProjects(): Promise<Project[]> {
  return invoke<Project[]>('list_projects');
}

export async function updateProject(
  id: string,
  updates: {
    name?: string;
    projectType?: string;
    classes?: ClassDefinition[];
  }
): Promise<void> {
  return invoke('update_project', { id, ...updates });
}

export async function deleteProject(id: string): Promise<void> {
  return invoke('delete_project', { id });
}

export async function saveClasses(
  projectId: string,
  classes: ClassDefinition[],
): Promise<void> {
  return invoke('save_classes', { projectId, classes });
}

export async function setProjectFolder(projectId: string, folder: string | null): Promise<void> {
  return invoke('set_project_folder', { projectId, folder });
}

// ─── Image Commands ──────────────────────────────────────────────────────────

/** Resultado de una subida por lote: las que entraron y las que fallaron. */
export interface UploadReport {
  ids: string[];
  failed: { file: string; error: string }[];
}

export async function uploadImages(
  projectId: string,
  filePaths: string[]
): Promise<UploadReport> {
  return invoke<UploadReport>('upload_images', { projectId, filePaths });
}

export async function uploadImageBytes(
  projectId: string,
  fileName: string,
  data: number[] | Uint8Array,
  annotations: Annotation[] = []
): Promise<string> {
  return invoke<string>('upload_image_bytes', {
    projectId,
    fileName,
    data,
    annotations,
  });
}

export async function getImage(projectId: string, id: string): Promise<TauriAnnotixImage | null> {
  return invoke<TauriAnnotixImage | null>('get_image', { projectId, id });
}

export async function listImagesByProject(
  projectId: string
): Promise<TauriAnnotixImage[]> {
  return invoke<TauriAnnotixImage[]>('list_images_by_project', { projectId });
}

export async function getImageData(projectId: string, id: string): Promise<number[]> {
  return invoke<number[]>('get_image_data', { projectId, id });
}

export async function getImageFilePath(projectId: string, id: string): Promise<string> {
  return invoke<string>('get_image_file_path', { projectId, id });
}

export async function saveAnnotations(
  projectId: string,
  imageId: string,
  annotations: Annotation[]
): Promise<void> {
  return invoke('save_annotations', { projectId, imageId, annotations });
}

export async function deleteImage(projectId: string, id: string): Promise<void> {
  return invoke('delete_image', { projectId, id });
}

// ─── TimeSeries Commands ─────────────────────────────────────────────────────

export async function createTimeseries(
  projectId: string,
  name: string,
  data: unknown,
  annotations: TimeSeriesAnnotation[] = []
): Promise<string> {
  return invoke<string>('create_timeseries', { projectId, name, data, annotations });
}

export async function getTimeseries(
  projectId: string,
  id: string
): Promise<TauriTimeSeriesRecord | null> {
  return invoke<TauriTimeSeriesRecord | null>('get_timeseries', { projectId, id });
}

export async function listTimeseriesByProject(
  projectId: string
): Promise<TauriTimeSeriesRecord[]> {
  return invoke<TauriTimeSeriesRecord[]>('list_timeseries_by_project', {
    projectId,
  });
}

export async function saveTsAnnotations(
  projectId: string,
  timeseriesId: string,
  annotations: TimeSeriesAnnotation[]
): Promise<void> {
  return invoke('save_ts_annotations', { projectId, timeseriesId, annotations });
}

export async function deleteTimeseries(projectId: string, id: string): Promise<void> {
  return invoke('delete_timeseries', { projectId, id });
}

// ─── Storage Commands ────────────────────────────────────────────────────────

export async function getStorageInfo(): Promise<StorageInfo> {
  return invoke<StorageInfo>('get_storage_info');
}

// ─── Video Commands ─────────────────────────────────────────────────────────

export async function getVideoInfo(path: string): Promise<VideoInfo> {
  return invoke<VideoInfo>('get_video_info', { path });
}

export async function uploadVideo(
  projectId: string,
  filePath: string,
  fpsExtraction: number
): Promise<string> {
  return invoke<string>('upload_video', { projectId, filePath, fpsExtraction });
}

export async function extractVideoFrames(
  projectId: string,
  videoId: string
): Promise<number> {
  return invoke<number>('extract_video_frames', { projectId, videoId });
}

export async function getVideo(projectId: string, videoId: string): Promise<Video | null> {
  return invoke<Video | null>('get_video', { projectId, videoId });
}

export async function listVideosByProject(projectId: string): Promise<Video[]> {
  return invoke<Video[]>('list_videos_by_project', { projectId });
}

export async function listFramesByVideo(projectId: string, videoId: string): Promise<AnnotixImage[]> {
  return invoke<AnnotixImage[]>('list_frames_by_video', { projectId, videoId });
}

export async function deleteVideo(projectId: string, videoId: string): Promise<void> {
  return invoke('delete_video', { projectId, videoId });
}

/** Pide cancelar la extracción en curso. Devuelve false si no había ninguna. */
export async function cancelVideoExtraction(videoId: string): Promise<boolean> {
  return invoke<boolean>('cancel_video_extraction', { videoId });
}

export async function createTrack(
  projectId: string,
  videoId: string,
  classId: number,
  label?: string
): Promise<string> {
  return invoke<string>('create_track', { projectId, videoId, classId, label });
}

export async function listTracksByVideo(projectId: string, videoId: string): Promise<VideoTrack[]> {
  return invoke<VideoTrack[]>('list_tracks_by_video', { projectId, videoId });
}

export async function updateTrack(
  projectId: string,
  trackId: string,
  videoId: string,
  updates: { classId?: number; label?: string; enabled?: boolean; interpolation?: string; extend?: string }
): Promise<void> {
  return invoke('update_track', { request: { projectId, trackId, videoId, ...updates } });
}

export async function deleteTrack(projectId: string, trackId: string, videoId: string): Promise<void> {
  return invoke('delete_track', { projectId, trackId, videoId });
}

export async function setKeyframe(
  projectId: string,
  trackId: string,
  videoId: string,
  frameIndex: number,
  bboxX: number,
  bboxY: number,
  bboxWidth: number,
  bboxHeight: number
): Promise<void> {
  return invoke('set_keyframe', {
    request: { projectId, trackId, videoId, frameIndex, bboxX, bboxY, bboxWidth, bboxHeight },
  });
}

export async function deleteKeyframe(
  projectId: string,
  trackId: string,
  videoId: string,
  frameIndex: number
): Promise<void> {
  return invoke('delete_keyframe', { projectId, trackId, videoId, frameIndex });
}

export async function toggleKeyframeEnabled(
  projectId: string,
  trackId: string,
  videoId: string,
  frameIndex: number,
  enabled: boolean
): Promise<void> {
  return invoke('toggle_keyframe_enabled', {
    request: { projectId, trackId, videoId, frameIndex, enabled },
  });
}

/**
 * Marca o desmarca una imagen como fondo (sin objetos, a propósito).
 * En detección eso la convierte en un negativo real en vez de descartarla.
 */
export async function setImageBackground(
  projectId: string,
  imageId: string,
  isBackground: boolean
): Promise<void> {
  return invoke('set_image_background', { projectId, imageId, isBackground });
}

export async function bakeVideoTracks(projectId: string, videoId: string): Promise<number> {
  return invoke<number>('bake_video_tracks', { projectId, videoId });
}

/** Resultado de propagar un track hacia adelante con el seguidor. */
export interface TrackingResult {
  tracked: number;
  keyframes: number;
  lastFrame: number;
  /** `completed` | `lost` | `end` | `noTexture` */
  reason: string;
  worstScore: number;
}

export async function trackObjectForward(
  projectId: string,
  videoId: string,
  trackId: string,
  fromFrame: number,
  maxFrames: number,
  minScore?: number
): Promise<TrackingResult> {
  return invoke<TrackingResult>('track_object_forward', {
    request: { projectId, videoId, trackId, fromFrame, maxFrames, minScore },
  });
}

// ─── Audio Commands ─────────────────────────────────────────────────────────

export async function uploadAudio(
  projectId: string,
  filePath: string,
  durationMs: number,
  sampleRate: number,
  language?: string
): Promise<string> {
  return invoke<string>('upload_audio', {
    request: { projectId, filePath, durationMs, sampleRate, language },
  });
}

export async function getAudio(projectId: string, id: string): Promise<Audio | null> {
  return invoke<Audio | null>('get_audio', { projectId, id });
}

export async function listAudioByProject(projectId: string): Promise<Audio[]> {
  return invoke<Audio[]>('list_audio_by_project', { projectId });
}

export async function saveTranscription(
  projectId: string,
  audioId: string,
  transcription: string,
  speakerId?: string,
  language?: string
): Promise<void> {
  return invoke('save_transcription', {
    request: { projectId, audioId, transcription, speakerId, language },
  });
}

export async function deleteAudio(projectId: string, id: string): Promise<void> {
  return invoke('delete_audio', { projectId, id });
}

export async function getAudioFilePath(projectId: string, audioId: string): Promise<string> {
  return invoke<string>('get_audio_file_path', { projectId, audioId });
}

export async function getAudioData(projectId: string, audioId: string): Promise<number[]> {
  return invoke<number[]>('get_audio_data', { projectId, audioId });
}

export async function saveAudioAnnotation(
  projectId: string,
  audioId: string,
  data: {
    transcription?: string;
    speakerId?: string;
    language?: string;
    segments?: AudioSegment[];
    classId?: number | null;
    events?: AudioEvent[];
  }
): Promise<void> {
  return invoke('save_audio_annotation', {
    request: {
      projectId,
      audioId,
      transcription: data.transcription ?? null,
      speakerId: data.speakerId ?? null,
      language: data.language ?? null,
      segments: data.segments ?? null,
      // `null` explícito = quitar la clase (el backend borra con un negativo;
      // un `None` significa «no tocar»).
      classId: data.classId === null ? -1 : (data.classId ?? null),
      events: data.events ?? null,
    },
  });
}

// ─── Audio Edit Commands ────────────────────────────────────────────────────

export async function audioTrim(
  projectId: string, audioId: string, startMs: number, endMs: number
): Promise<string> {
  return invoke<string>('audio_trim', { projectId, audioId, startMs, endMs });
}

export async function audioCut(
  projectId: string, audioId: string, startMs: number, endMs: number
): Promise<string> {
  return invoke<string>('audio_cut', { projectId, audioId, startMs, endMs });
}

export async function audioDeleteRange(
  projectId: string, audioId: string, startMs: number, endMs: number
): Promise<string> {
  return invoke<string>('audio_delete_range', { projectId, audioId, startMs, endMs });
}

export async function audioSplit(
  projectId: string, audioId: string, splitMs: number
): Promise<string[]> {
  return invoke<string[]>('audio_split', { projectId, audioId, splitMs });
}

export async function audioSilenceRange(
  projectId: string, audioId: string, startMs: number, endMs: number
): Promise<string> {
  return invoke<string>('audio_silence_range', { projectId, audioId, startMs, endMs });
}

export async function audioNormalize(
  projectId: string, audioId: string
): Promise<string> {
  return invoke<string>('audio_normalize', { projectId, audioId });
}

export async function audioEqualize(
  projectId: string, audioId: string, preset: string
): Promise<string> {
  return invoke<string>('audio_equalize', { projectId, audioId, preset });
}

// ─── Event Listeners (reactividad) ──────────────────────────────────────────

export function onProjectsChanged(callback: () => void): Promise<UnlistenFn> {
  return listen('db:projects-changed', () => callback());
}

/** Payload enriquecido emitido por el backend (>= 0.x).
 * Mantenemos compat con el formato legacy (string proyecto). */
export interface ImagesChangedPayload {
  projectId?: string | null;
  action?: 'added' | 'updated' | 'deleted';
  imageIds?: string[];
}

function parseImagesChanged(payload: unknown): ImagesChangedPayload {
  if (typeof payload === 'string') return { projectId: payload };
  if (payload && typeof payload === 'object') return payload as ImagesChangedPayload;
  return {};
}

export function onImagesChanged(
  callback: (projectId: string | null | undefined, payload: ImagesChangedPayload) => void
): Promise<UnlistenFn> {
  return listen<unknown>('db:images-changed', (event) => {
    const parsed = parseImagesChanged(event.payload);
    callback(parsed.projectId ?? null, parsed);
  });
}

function parseProjectIdPayload(payload: unknown): string | null {
  if (typeof payload === 'string') return payload;
  if (payload && typeof payload === 'object') {
    const obj = payload as { projectId?: string | null };
    return obj.projectId ?? null;
  }
  return null;
}

export function onTimeseriesChanged(
  callback: (projectId: string | null) => void
): Promise<UnlistenFn> {
  return listen<unknown>('db:timeseries-changed', (event) =>
    callback(parseProjectIdPayload(event.payload))
  );
}

export function onVideosChanged(
  callback: (projectId: string | null) => void
): Promise<UnlistenFn> {
  return listen<unknown>('db:videos-changed', (event) =>
    callback(parseProjectIdPayload(event.payload))
  );
}

export function onAudioChanged(
  callback: (projectId: string) => void
): Promise<UnlistenFn> {
  return listen<string>('db:audio-changed', (event) =>
    callback(event.payload)
  );
}

// ─── TTS Guided Recording Commands ─────────────────────────────────────────

export async function getTtsSentences(projectId: string): Promise<TtsSentence[]> {
  return invoke<TtsSentence[]>('get_tts_sentences', { projectId });
}

export async function saveTtsSentences(projectId: string, sentences: TtsSentence[]): Promise<void> {
  return invoke('save_tts_sentences', { projectId, sentences });
}

export async function saveTtsRecording(
  projectId: string,
  sentenceId: string,
  audioBase64: string,
  fileExt: string,
  durationMs: number,
  sampleRate: number,
): Promise<string> {
  return invoke<string>('save_tts_recording', {
    request: { projectId, sentenceId, audioBase64, fileExt, durationMs, sampleRate },
  });
}

export async function linkTtsUpload(
  projectId: string,
  sentenceId: string,
  audioId: string,
): Promise<void> {
  return invoke('link_tts_upload', { projectId, sentenceId, audioId });
}

export async function getLlmConfig(): Promise<LlmConfig | null> {
  return invoke<LlmConfig | null>('get_llm_config');
}

export async function saveLlmConfig(llmConfig: LlmConfig): Promise<void> {
  return invoke('save_llm_config', { llmConfig });
}

export async function generateTtsWithLlm(
  language: string,
  count: number,
  domain: string,
  length: string,
): Promise<string[]> {
  return invoke<string[]>('generate_tts_with_llm', { language, count, domain, length });
}

export interface PhoneticAnalysis {
  available: boolean;
  foundPhonemes: string[];
  inventory: string[];
  missing: string[];
}

export async function analyzePhoneticCoverage(
  texts: string[],
  language: string,
): Promise<PhoneticAnalysis> {
  return invoke<PhoneticAnalysis>('analyze_phonetic_coverage', { texts, language });
}

export function onTtsChanged(
  callback: (projectId: string) => void
): Promise<UnlistenFn> {
  return listen<string>('db:tts-changed', (event) =>
    callback(event.payload)
  );
}

export function onTracksChanged(
  callback: (videoId: string) => void
): Promise<UnlistenFn> {
  return listen<string>('db:tracks-changed', (event) =>
    callback(event.payload)
  );
}

// ─── Pixel processing (Rust-accelerated) ─────────────────────────────────────

export async function processImageFilters(
  projectId: string,
  imageId: string,
  clahe: number,
  sharpness: number,
  claheMode: 'luma' | 'rgb' = 'luma',
): Promise<string> {
  return invoke<string>('process_image_filters', {
    projectId,
    imageId,
    clahe,
    sharpness,
    claheMode,
  });
}

export interface MaskInput {
  base64png: string;
  classId: number;
}

export interface MaskUpdate {
  index: number;
  base64png: string | null;
}

export interface ReclassifyResult {
  updatedMasks: MaskUpdate[];
  newMask: string | null;
  removedSource: boolean;
  changed: boolean;
}

export async function reclassifyMaskIsland(
  masksBase64: MaskInput[],
  clickX: number,
  clickY: number,
  imageWidth: number,
  imageHeight: number,
  targetClassId: number,
  targetColor: string,
): Promise<ReclassifyResult> {
  return invoke<ReclassifyResult>('reclassify_mask_island', {
    masksBase64,
    clickX,
    clickY,
    imageWidth,
    imageHeight,
    targetClassId,
    targetColor,
  });
}

export async function computeAudioPeaks(
  samples: Float32Array | number[],
  numPeaks: number,
): Promise<number[]> {
  return invoke<number[]>('compute_audio_peaks', {
    samples: Array.from(samples),
    numPeaks,
  });
}

export async function extractPdfPages(
  projectId: string,
  pdfPath: string,
  dpi?: number,
): Promise<string[]> {
  return invoke<string[]>('extract_pdf_pages', {
    projectId,
    pdfPath,
    dpi: dpi ?? null,
  });
}

export interface PdfExtractionProgress {
  pdfPath: string;
  progress: number;
  current: number;
  total: number;
}

export function onPdfExtractionProgress(
  callback: (data: PdfExtractionProgress) => void,
): Promise<UnlistenFn> {
  return listen<PdfExtractionProgress>('pdf:extraction-progress', (event) =>
    callback(event.payload)
  );
}

// ============================================================================
// SAM — Segment Anything Model
// ============================================================================

export interface SamAppModel {
  id: string;
  name: string;
  kind: 'encoder' | 'decoder';
  file: string;
  size: number;
  uploaded: number;
}

export function samListAppModels(): Promise<SamAppModel[]> {
  return invoke<SamAppModel[]>('sam_list_app_models');
}

/**
 * Un modelo SAM que la app sabe descargar.
 *
 * `verified` dice si alguien lo ejecutó de verdad contra el smoke test. Un
 * modelo sin verificar se puede bajar, pero nadie ha comprobado que funcione —
 * y eso hay que enseñarlo antes de que alguien se baje cientos de megas.
 */
export interface SamCatalogEntry {
  id: string;
  name: string;
  /** `general` | `radiologia` | `microscopia`. */
  domain: string;
  description: string;
  license: string;
  source: string;
  encoderUrl: string;
  decoderUrl: string;
  encoderMb: number;
  decoderMb: number;
  verified: boolean;
  caveats: string[];
}

/** Avance de una descarga, por el evento `sam:download-progress`. */
export interface SamDownloadProgress {
  modelId: string;
  part: 'encoder' | 'decoder';
  downloadedBytes: number;
  totalBytes: number | null;
}

export function samCatalog(): Promise<SamCatalogEntry[]> {
  return invoke<SamCatalogEntry[]>('sam_catalog');
}

/** Descarga el par del catálogo y lo registra. Devuelve [encoder, decoder]. */
export function samDownloadFromCatalog(modelId: string): Promise<SamAppModel[]> {
  return invoke<SamAppModel[]>('sam_download_from_catalog', { modelId });
}

export function samUploadAppModel(
  srcPath: string,
  name: string,
  kind: 'encoder' | 'decoder',
): Promise<SamAppModel> {
  return invoke<SamAppModel>('sam_upload_app_model', { srcPath, name, kind });
}

export function samDeleteAppModel(modelId: string): Promise<void> {
  return invoke<void>('sam_delete_app_model', { modelId });
}

export function samLoadModel(
  encoderModelId: string,
  decoderModelId: string,
): Promise<string> {
  return invoke<string>('sam_load_model', {
    encoderModelId,
    decoderModelId,
  });
}

export function samEncodeImage(
  projectId: string,
  imageId: string,
): Promise<SamEncodeInfo> {
  return invoke<SamEncodeInfo>('sam_encode_image', { projectId, imageId });
}

export function samPredict(prompts: SamPrompts, imageId?: string | null): Promise<SamPrediction> {
  return invoke<SamPrediction>('sam_predict', { prompts, imageId: imageId ?? null });
}

export function samAutoGenerateMasks(
  projectId: string,
  imageId: string,
  config: AmgConfig,
  existingBboxes?: [number, number, number, number][],
): Promise<SamMask[]> {
  return invoke<SamMask[]>('sam_auto_generate_masks', {
    projectId,
    imageId,
    config,
    existingBboxes: existingBboxes ?? null,
  });
}

export function samGetCandidates(imageId: string): Promise<SamMask[]> {
  return invoke<SamMask[]>('sam_get_candidates', { imageId });
}

export function samRefilterCandidates(
  imageId: string,
  existingBboxes: [number, number, number, number][],
  overlapThresh: number,
): Promise<SamMask[]> {
  return invoke<SamMask[]>('sam_refilter_candidates', {
    imageId,
    existingBboxes,
    overlapThresh,
  });
}

export function samAcceptMask(
  imageId: string,
  maskId: string,
  activeMultimaskIdx: number,
  target: MaskTarget,
  dpTolerance: number,
): Promise<unknown> {
  return invoke<unknown>('sam_accept_mask', {
    imageId,
    maskId,
    activeMultimaskIdx,
    target,
    dpTolerance,
  });
}

export function samAcceptRefine(
  activeMultimaskIdx: number,
  target: MaskTarget,
  dpTolerance: number,
): Promise<unknown> {
  return invoke<unknown>('sam_accept_refine', {
    activeMultimaskIdx,
    target,
    dpTolerance,
  });
}

export function samClearRefine(): Promise<void> {
  return invoke<void>('sam_clear_refine');
}

export function samClearCache(): Promise<void> {
  return invoke<void>('sam_clear_cache');
}

export function onSamAmgProgress(
  callback: (data: SamAmgProgress) => void,
): Promise<UnlistenFn> {
  return listen<SamAmgProgress>('sam:amg_progress', (event) =>
    callback(event.payload),
  );
}
