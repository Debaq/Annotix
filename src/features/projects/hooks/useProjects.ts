import { Project, NewProject, ClassDefinition } from '@/lib/db';
import { projectService } from '../services/projectService';
import { useTauriQuery } from '@/hooks/useTauriQuery';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { confirm } from '@/lib/dialogs';

interface ClassUsage {
  annotations: number;
  tracks: number;
  audio: number;
  timeseries: number;
}

export function useProjects() {
  const { t } = useTranslation();
  const { data: projects, isLoading } = useTauriQuery(
    () => projectService.list(),
    [],
    ['db:projects-changed']
  );

  const createProject = async (project: NewProject) => {
    try {
      const id = await projectService.create(project);
      return id;
    } catch (error) {
      console.error('Failed to create project:', error);
      throw error;
    }
  };

  const updateProject = async (id: string, updates: Partial<Project>) => {
    try {
      await projectService.update(id, updates);
    } catch (error) {
      console.error('Failed to update project:', error);
      throw error;
    }
  };

  const deleteProject = async (id: string) => {
    try {
      await projectService.delete(id);
    } catch (error) {
      console.error('Failed to delete project:', error);
      throw error;
    }
  };

  /**
   * Guarda las clases. Devuelve `false` si el usuario canceló.
   *
   * Borrar una clase elimina sus anotaciones, tracks de vídeo y eventos de
   * audio. Antes pasaba sin aviso: aquí se cuenta lo que se pierde y se pide
   * confirmación.
   */
  const saveClasses = async (id: string, classes: ClassDefinition[]): Promise<boolean> => {
    try {
      const current = projects?.find((p) => p.id === id)?.classes ?? [];
      const kept = new Set(classes.map((c) => c.id));
      const removed = current.filter((c) => !kept.has(c.id));
      if (removed.length > 0) {
        const usage = await invoke<Record<string, ClassUsage>>('get_class_usage', {
          projectId: id,
        });
        const lost = removed
          .map((c) => {
            const u = usage[String(c.id)];
            const count = u ? u.annotations + u.tracks + u.audio + u.timeseries : 0;
            return { name: c.name, count };
          })
          .filter((l) => l.count > 0);
        if (lost.length > 0) {
          const list = lost
            .map((l) => t('classes.deleteWarningItem', { name: l.name, count: l.count }))
            .join('\n');
          const ok = await confirm(t('classes.deleteWarning', { list }), { kind: 'warning' });
          if (!ok) return false;
        }
      }
      await projectService.saveClasses(id, classes);
      return true;
    } catch (error) {
      console.error('Failed to save classes:', error);
      throw error;
    }
  };

  return {
    projects: projects || [],
    isLoading,
    createProject,
    updateProject,
    deleteProject,
    saveClasses,
  };
}
