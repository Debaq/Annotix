import { useEffect, useState, useCallback } from 'react';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { useUIStore } from '@/features/core/store/uiStore';
import { imageService } from '@/features/gallery/services/imageService';
import * as tauriDb from '@/lib/tauriDb';
import { useUploadFailureToast } from '@/hooks/useUploadFailureToast';

const IMAGE_EXTENSIONS = ['jpg', 'jpeg', 'png', 'webp', 'bmp', 'gif'];

function getExtension(path: string): string {
  return path.split('.').pop()?.toLowerCase() ?? '';
}

// Tipos de proyecto que aceptan imágenes; soltar un archivo con otro tipo de
// proyecto abierto (audio, series, tabular) lo subiría a donde no corresponde.
const IMAGE_PROJECT_TYPES = [
  'bbox', 'mask', 'polygon', 'keypoints', 'landmarks', 'obb',
  'classification', 'multi-label-classification', 'instance-segmentation',
];

function isImagePath(path: string): boolean {
  return IMAGE_EXTENSIONS.includes(getExtension(path));
}

function isPdfPath(path: string): boolean {
  return getExtension(path) === 'pdf';
}

function isSupportedPath(path: string): boolean {
  return isImagePath(path) || isPdfPath(path);
}

interface FileDropState {
  isDragging: boolean;
  isUploading: boolean;
  fileCount: number;
}

export function useFileDrop(): FileDropState {
  const [isDragging, setIsDragging] = useState(false);
  const [isUploading, setIsUploading] = useState(false);
  const [fileCount, setFileCount] = useState(0);
  const avisarFallos = useUploadFailureToast();

  const handleDrop = useCallback(async (paths: string[]) => {
    const projectId = useUIStore.getState().currentProjectId;
    if (!projectId) return;
    const proyecto = await tauriDb.getProject(projectId).catch(() => null);
    if (!proyecto || !IMAGE_PROJECT_TYPES.includes(proyecto.type)) return;

    const imagePaths = paths.filter(isImagePath);
    const pdfPaths = paths.filter(isPdfPath);
    if (imagePaths.length === 0 && pdfPaths.length === 0) return;

    setIsUploading(true);
    setFileCount(imagePaths.length + pdfPaths.length);
    try {
      if (imagePaths.length > 0) {
        avisarFallos(await imageService.uploadFromPaths(projectId, imagePaths));
      }
      for (const pdfPath of pdfPaths) {
        await tauriDb.extractPdfPages(projectId, pdfPath);
      }
    } catch (error) {
      console.error('Failed to upload dropped files:', error);
    } finally {
      setIsUploading(false);
      setFileCount(0);
    }
  }, [avisarFallos]);

  useEffect(() => {
    // `cancelled` evita filtrar el listener si el efecto se limpia antes de que
    // la promesa resuelva (StrictMode): sin él cada drop se procesaba dos veces.
    let cancelled = false;
    let unlisten: (() => void) | null = null;

    getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === 'enter') {
        const hasSupported = payload.paths.some(isSupportedPath);
        if (hasSupported) {
          setIsDragging(true);
          setFileCount(payload.paths.filter(isSupportedPath).length);
        }
      } else if (payload.type === 'over') {
        // mantener estado
      } else if (payload.type === 'drop') {
        setIsDragging(false);
        handleDrop(payload.paths);
      } else {
        // leave / cancel
        setIsDragging(false);
        setFileCount(0);
      }
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [handleDrop]);

  return { isDragging, isUploading, fileCount };
}
