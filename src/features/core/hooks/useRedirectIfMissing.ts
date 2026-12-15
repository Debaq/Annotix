import { useEffect, useRef } from 'react';
import { useNavigate } from 'react-router-dom';
import { listen, UnlistenFn } from '@tauri-apps/api/event';

/**
 * Vuelve a la lista de proyectos si el recurso de la ruta (proyecto, vídeo) no
 * existe: borrado por P2P, enlace guardado, etc. `useCurrentProject` y
 * `useCurrentVideo` devuelven `null` tanto cargando como inexistente, y las
 * vistas se quedaban en un spinner eterno. La comprobación es una consulta
 * propia, no el estado de esos hooks, porque justo tras cambiar de ruta ese
 * estado aún es el de la ruta anterior y daría un falso «no existe».
 *
 * @param existe  devuelve true si existe; un error o `false` cuentan como ausente
 * @param eventos eventos Tauri tras los cuales se vuelve a comprobar
 */
export function useRedirectIfMissing(
  existe: () => Promise<boolean>,
  deps: unknown[],
  eventos: string[] = []
) {
  const navigate = useNavigate();
  const existeRef = useRef(existe);
  existeRef.current = existe;

  useEffect(() => {
    let cancelled = false;
    const comprobar = async () => {
      let ok: boolean;
      try {
        ok = await existeRef.current();
      } catch {
        ok = false;
      }
      if (!cancelled && !ok) navigate('/', { replace: true });
    };
    void comprobar();

    const unlisteners: Promise<UnlistenFn>[] = eventos.map((n) => listen(n, () => void comprobar()));
    return () => {
      cancelled = true;
      unlisteners.forEach((p) => p.then((u) => u()));
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [navigate, ...deps, ...eventos]);
}
