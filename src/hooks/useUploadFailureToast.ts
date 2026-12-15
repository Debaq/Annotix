import { useCallback } from 'react';
import { useTranslation } from 'react-i18next';
import { useToast } from '@/components/hooks/use-toast';
import type { UploadReport } from '@/lib/tauriDb';

/**
 * Avisa al usuario de las imágenes de un lote que no pudieron subirse. El
 * backend acepta las buenas y devuelve las que fallaron; sin este aviso la
 * galería simplemente no cambiaba y nadie sabía por qué.
 */
export function useUploadFailureToast() {
  const { t } = useTranslation();
  const { toast } = useToast();

  return useCallback(
    (report: UploadReport) => {
      if (report.failed.length === 0) return;
      const nombres = report.failed
        .slice(0, 3)
        .map(f => f.file.split(/[\\/]/).pop() ?? f.file)
        .join(', ');
      toast({
        title: t(
          'gallery.uploadFailed',
          '{{failed}} imágenes no se pudieron subir ({{ok}} sí entraron)',
          { failed: report.failed.length, ok: report.ids.length }
        ),
        description:
          report.failed.length > 3 ? `${nombres}…` : nombres,
        variant: 'destructive',
        duration: 8000,
      });
    },
    [t, toast]
  );
}
