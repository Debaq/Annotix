import { useEffect, useState, useMemo, useRef } from 'react';
import { Routes, Route, useParams, useNavigate, Navigate } from 'react-router-dom';
import { invoke } from '@tauri-apps/api/core';
import { AppLayout } from './features/core/components/AppLayout';
import { ProjectList } from './features/projects/components/ProjectList';
import { ImageGallery } from './features/gallery/components/ImageGallery';
import { CompactGallery } from './features/gallery/components/CompactGallery';
import { CompactClassesBar } from './features/gallery/components/CompactClassesBar';
import { AnnotationCanvas } from './features/canvas/components/AnnotationCanvas';
import { ClassificationPanel } from './features/classification/components/ClassificationPanel';
import { TimeSeriesGallery } from './features/timeseries/components/TimeSeriesGallery';
import { TimeSeriesCanvas } from './features/timeseries/components/TimeSeriesCanvas';
import { VideoView } from './features/video/components/VideoView';
import { TabularView } from './features/tabular/components/TabularView';
import { AudioGallery } from './features/audio/components/AudioGallery';
import { AudioAnnotator } from './features/audio/components/AudioAnnotator';
import { TtsRecordingMode } from './features/audio/components/TtsRecordingMode';
import { SettingsPage } from './features/settings/components/SettingsPage';
import { SetupScreen } from './features/setup/SetupScreen';
import { useUIStore } from './features/core/store/uiStore';
import { projectService } from './features/projects/services/projectService';
import { useRedirectIfMissing } from './features/core/hooks/useRedirectIfMissing';
import { useValidActiveClass } from './features/core/hooks/useValidActiveClass';
import { useKeyboardShortcuts } from './features/core/hooks/useKeyboardShortcuts';
import { useUpdateCheck } from './features/core/hooks/useUpdateCheck';
import { useCurrentProject } from './features/projects/hooks/useCurrentProject';
import { useAnnotations } from './features/canvas/hooks/useAnnotations';
import { Button } from './components/ui/button';
import { ProjectType } from './lib/db';
import { Toaster } from '@/components/ui/toaster';
import { TooltipProvider } from '@/components/ui/tooltip';
import { toast } from '@/hooks/use-toast';
import { ConfirmDialog } from './features/core/components/ConfirmDialog';
import { useP2pSession } from './features/p2p/hooks/useP2pSession';
import { useStudySession } from './features/study/useStudySession';
import { TeamView } from './features/p2p/components/TeamView';
import { useTranslation } from 'react-i18next';
import { AnnotationPanelActions } from './features/core/components/AnnotationPanelActions';
import { ManageClassesDialog } from './features/projects/components/ManageClassesDialog';
import { CLASS_SHORTCUTS } from './features/core/constants';
import { cn } from '@/lib/utils';
import { SplashScreen } from './features/core/components/SplashScreen';
import { useClassCounts } from './features/projects/hooks/useClassCounts';
import { useAnnotationStore } from './features/canvas/hooks/useAnnotations';
import type { ClassDefinition } from './lib/db';

interface ClassRowProps {
  cls: ClassDefinition;
  index: number;
  active: boolean;
  onClick: () => void;
  imageCount?: number;
  projectCount?: number;
}

const ClassRow = ({ cls, index, active, onClick, imageCount, projectCount }: ClassRowProps) => (
  <button
    onClick={onClick}
    className={cn(
      'flex w-full items-center gap-2 rounded-lg border p-2 transition-all',
      active
        ? 'border-[var(--annotix-primary)] bg-[var(--annotix-primary)]/10 shadow-sm'
        : 'border-[var(--annotix-border)] bg-[var(--annotix-white)] hover:border-[var(--annotix-primary)]/50',
    )}
  >
    {index < CLASS_SHORTCUTS.length ? (
      <span className="flex h-6 w-6 items-center justify-center rounded bg-[var(--annotix-gray-light)] text-[10px] font-mono font-bold">
        {CLASS_SHORTCUTS[index]}
      </span>
    ) : (
      <span className="flex h-6 w-6 items-center justify-center rounded bg-[var(--annotix-gray-light)] text-xs font-medium">
        {index + 1}
      </span>
    )}
    <div
      className="h-4 w-4 rounded-full shrink-0 border border-black/20"
      style={{ backgroundColor: cls.color }}
    />
    <span className="flex-1 text-sm text-left font-medium truncate text-[var(--annotix-dark)]">
      {cls.name}
    </span>
    {(imageCount != null || projectCount != null) && (
      <span className="text-[10px] font-mono tabular-nums text-[var(--annotix-gray)] px-1.5 py-0.5 rounded bg-[var(--annotix-gray-light)]">
        {imageCount != null ? `${imageCount}/${projectCount ?? 0}` : projectCount}
      </span>
    )}
    {active && <div className="h-2 w-2 rounded-full bg-[var(--annotix-primary)]" />}
  </button>
);

function useImageByClassCounts() {
  const annotations = useAnnotationStore((s) => s.annotations);
  return useMemo(() => {
    const m: Record<number, number> = {};
    for (const a of annotations) {
      if (a.classId == null) continue;
      m[a.classId] = (m[a.classId] ?? 0) + 1;
    }
    return m;
  }, [annotations]);
}

// Helper functions
function isTimeSeriesProject(type: ProjectType): boolean {
  return [
    'timeseries-classification',
    'timeseries-forecasting',
    'anomaly-detection',
    'timeseries-segmentation',
    'pattern-recognition',
    'event-detection',
    'timeseries-regression',
    'clustering',
    'imputation',
  ].includes(type);
}

function isClassificationProject(type: ProjectType): boolean {
  return type === 'classification' || type === 'multi-label-classification';
}

function isTabularProject(type: ProjectType): boolean {
  return type === 'tabular';
}

function isAudioProject(type: ProjectType): boolean {
  return ['audio-classification', 'speech-recognition', 'sound-event-detection', 'tts-recording'].includes(type);
}

function isTtsProject(type: ProjectType): boolean {
  return type === 'tts-recording';
}

function isSpeakerProject(type: ProjectType): boolean {
  return type === 'speech-recognition';
}

// --- Route Components ---

const ProjectView = () => {
  const { projectId } = useParams();
  const { setCurrentProjectId, setCurrentImageId, setCurrentTimeSeriesId, activeClassId, setActiveClassId } = useUIStore();
  const { project } = useCurrentProject();
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { byClass: projectByClass } = useClassCounts();

  // Sync URL -> Store
  useEffect(() => {
    if (projectId) {
      setCurrentProjectId(projectId);
      // Reset selections when at project root
      setCurrentImageId(null);
      setCurrentTimeSeriesId(null);
    }
  }, [projectId, setCurrentProjectId, setCurrentImageId, setCurrentTimeSeriesId]);

  // Clase activa válida (no se reinicia en cada recarga del proyecto)
  useValidActiveClass(project?.classes);

  // Proyecto inexistente (borrado, enlace viejo): volver a la lista.
  useRedirectIfMissing(
    async () => !projectId || (await projectService.get(projectId)) !== undefined,
    [projectId],
    ['db:projects-changed']
  );

  if (!project) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-4">
        <i className="fas fa-spinner fa-spin text-4xl text-muted-foreground"></i>
        <p className="text-sm text-muted-foreground">{t('common.loadingProject')}</p>
      </div>
    );
  }

  if (isTabularProject(project.type)) {
    return <TabularView />;
  }

  if (isTtsProject(project.type)) {
    return (
      <TtsRecordingMode
        projectId={project.id!}
        onBack={() => navigate('/')}
      />
    );
  }

  if (isAudioProject(project.type)) {
    return (
      <div className="annotix-layout">
        {/* LEFT: Audio Gallery */}
        <div className="annotix-panel">
          <AudioGallery />
        </div>

        {/* CENTER: placeholder */}
        <div className="flex items-center justify-center bg-[var(--annotix-light)]">
          <div className="text-center text-[var(--annotix-gray)]">
            <i className="fas fa-headphones text-6xl mb-4 opacity-20"></i>
            <p className="text-lg font-medium">{t('audio.selectAudio', 'Select an audio file')}</p>
          </div>
        </div>

        {/* RIGHT: Classes/Speakers + Back */}
        <div className="annotix-panel border-l">
          {project.classes.length > 0 && (
            <div className="annotix-panel-section">
              <div className="flex items-center justify-between mb-3">
                <h3>{isSpeakerProject(project.type) ? t('audio.speakers', 'Speakers') : t('common.classes')}</h3>
                <ManageClassesDialog
                  project={project}
                  trigger={
                    <button className="h-7 px-2 rounded text-xs bg-[var(--annotix-primary)] text-white hover:bg-[var(--annotix-primary-dark)] transition-colors flex items-center gap-1">
                      <i className="fas fa-cog"></i>
                      {t('classes.manage')}
                    </button>
                  }
                />
              </div>
              <div className="space-y-2">
                {project.classes.map((cls, index) => (
                  <ClassRow
                    key={cls.id}
                    cls={cls}
                    index={index}
                    active={activeClassId === cls.id}
                    onClick={() => setActiveClassId(cls.id)}
                    projectCount={projectByClass[cls.id] ?? 0}
                  />
                ))}
              </div>
            </div>
          )}

          <div className="annotix-panel-section">
            <h3 className="mb-3">{t('common.actions')}</h3>
            <div className="space-y-2">
              <ManageClassesDialog
                project={project}
                trigger={
                  <Button variant="outline" className="w-full annotix-btn annotix-btn-outline">
                    <i className="fas fa-cog mr-2"></i>
                    {t('classes.manage')}
                  </Button>
                }
              />
              <Button
                variant="outline"
                className="w-full annotix-btn annotix-btn-outline"
                onClick={() => { setCurrentProjectId(null); navigate('/'); }}
              >
                <i className="fas fa-arrow-left mr-2"></i>
                {t('common.backToProjects')}
              </Button>
            </div>
          </div>
        </div>
      </div>
    );
  }

  if (isTimeSeriesProject(project.type)) {
    return <TimeSeriesGallery />;
  }

  // LAYOUT LEGACY: 3 columnas (Galería | Canvas | Clases)
  return (
    <div className="annotix-layout">
      {/* LEFT PANEL: Image Gallery */}
      <div className="annotix-panel">
        <ImageGallery />
      </div>

      {/* CENTER: Empty for now (canvas will be shown when image is selected) */}
      <div className="flex items-center justify-center bg-[var(--annotix-light)]">
        <div className="text-center text-[var(--annotix-gray)]">
          <i className="fas fa-images text-6xl mb-4 opacity-20"></i>
          <p className="text-lg font-medium">{t('gallery.selectImage')}</p>
          <p className="text-sm mt-2 opacity-70">{t('gallery.uploadOrSelect')}</p>
        </div>
      </div>

      {/* RIGHT PANEL: Classes */}
      <div className="annotix-panel border-l">
        <div className="annotix-panel-section">
          <div className="flex items-center justify-between mb-3">
            <h3>{t('common.classes')}</h3>
            <ManageClassesDialog
              project={project}
              trigger={
                <button
                  className="h-7 px-2 rounded text-xs bg-[var(--annotix-primary)] text-white hover:bg-[var(--annotix-primary-dark)] transition-colors flex items-center gap-1"
                >
                  <i className="fas fa-cog"></i>
                  {t('classes.manage')}
                </button>
              }
            />
          </div>
          <div className="space-y-2">
            {project.classes.map((cls, index) => (
              <ClassRow
                key={cls.id}
                cls={cls}
                index={index}
                active={activeClassId === cls.id}
                onClick={() => setActiveClassId(cls.id)}
                projectCount={projectByClass[cls.id] ?? 0}
              />
            ))}
          </div>
        </div>

        <div className="annotix-panel-section">
          <h3 className="mb-3">{t('common.actions')}</h3>
          <div className="space-y-2">
            <Button
              variant="outline"
              className="w-full annotix-btn annotix-btn-outline"
              onClick={() => {
                setCurrentProjectId(null);
                navigate('/');
              }}
            >
              <i className="fas fa-arrow-left mr-2"></i>
              {t('common.backToProjects')}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
};

const ImageView = () => {
  const { projectId, imageId } = useParams();
  const { setCurrentProjectId, setCurrentImageId, activeClassId, setActiveClassId, galleryMode, setGalleryMode } = useUIStore();
  const { project } = useCurrentProject();
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { byClass: projectByClass } = useClassCounts();
  const imageByClass = useImageByClassCounts();

  useEffect(() => {
    if (projectId) setCurrentProjectId(projectId);
    if (imageId) setCurrentImageId(imageId);
  }, [projectId, imageId, setCurrentProjectId, setCurrentImageId]);

  useValidActiveClass(project?.classes);

  useRedirectIfMissing(
    async () => !projectId || (await projectService.get(projectId)) !== undefined,
    [projectId],
    ['db:projects-changed']
  );

  if (!project) return null;

  if (isClassificationProject(project.type)) {
    return (
      <div className="flex h-full">
        <div className="flex-1 flex items-center justify-center p-8">
          <div className="w-full max-w-2xl">
            <ClassificationPanel />
          </div>
        </div>
      </div>
    );
  }

  const layoutCols =
    galleryMode === 'normal'
      ? 'var(--sidebar-width) minmax(0, 1fr) var(--right-panel-width)'
      : 'minmax(0, 1fr)';

  // LAYOUT LEGACY para Canvas: 3 columnas (Galería | Canvas | Clases)
  return (
    <div className="annotix-layout" style={{ gridTemplateColumns: layoutCols, gridTemplateRows: '100%' }}>
      {/* LEFT PANEL: Image Gallery (solo en modo normal) */}
      {galleryMode === 'normal' && (
        <div className="annotix-panel">
          <ImageGallery />
        </div>
      )}

      {/* CENTER: Canvas (con CompactGallery arriba si aplica) */}
      <div className="flex flex-col h-full min-h-0 relative">
        {galleryMode === 'compact' && <CompactGallery />}
        {galleryMode !== 'normal' && (
          <div className="flex items-stretch">
            {galleryMode === 'hidden' && (
              <button
                className="annotix-gallery-reveal-inline"
                onClick={() => setGalleryMode('compact')}
                title={t('gallery.show', 'Mostrar galería (G)')}
              >
                <i className="fas fa-images"></i>
              </button>
            )}
            <div className="flex-1 min-w-0">
              <CompactClassesBar />
            </div>
          </div>
        )}
        <div className="flex-1 min-h-0 relative">
          <AnnotationCanvas />
        </div>
      </div>

      {/* RIGHT PANEL: Classes (solo en modo normal) */}
      {galleryMode === 'normal' && (
      <div className="annotix-panel border-l">
        <div className="annotix-panel-section">
          <div className="flex items-center justify-between mb-3">
            <h3>{t('common.classes')}</h3>
            <ManageClassesDialog
              project={project}
              trigger={
                <button
                  className="h-7 px-2 rounded text-xs bg-[var(--annotix-primary)] text-white hover:bg-[var(--annotix-primary-dark)] transition-colors flex items-center gap-1"
                >
                  <i className="fas fa-cog"></i>
                  {t('classes.manage')}
                </button>
              }
            />
          </div>
          <div className="space-y-2">
            {project.classes.map((cls, index) => (
              <ClassRow
                key={cls.id}
                cls={cls}
                index={index}
                active={activeClassId === cls.id}
                onClick={() => setActiveClassId(cls.id)}
                imageCount={imageByClass[cls.id] ?? 0}
                projectCount={projectByClass[cls.id] ?? 0}
              />
            ))}
          </div>
        </div>

        <AnnotationPanelActions onBack={() => navigate(`/projects/${projectId}`)} />
      </div>
      )}
    </div>
  );
};

const AudioView = () => {
  const { projectId, audioId } = useParams();
  const { setCurrentProjectId, setCurrentAudioId, activeClassId, setActiveClassId } = useUIStore();
  const { project } = useCurrentProject();
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { byClass: projectByClass } = useClassCounts();

  useEffect(() => {
    if (projectId) setCurrentProjectId(projectId);
    if (audioId) setCurrentAudioId(audioId);
  }, [projectId, audioId, setCurrentProjectId, setCurrentAudioId]);

  const hasClasses = project && project.classes.length > 0;

  return (
    <div className="annotix-layout" style={{ gridTemplateColumns: hasClasses ? '280px 1fr 260px' : '280px 1fr' }}>
      <div className="annotix-panel">
        <AudioGallery />
      </div>
      <AudioAnnotator />
      {hasClasses && (
        <div className="annotix-panel border-l">
          <div className="annotix-panel-section">
            <div className="flex items-center justify-between mb-3">
              <h3>{isSpeakerProject(project.type) ? t('audio.speakers', 'Speakers') : t('common.classes')}</h3>
              <ManageClassesDialog
                project={project}
                trigger={
                  <button className="h-7 px-2 rounded text-xs bg-[var(--annotix-primary)] text-white hover:bg-[var(--annotix-primary-dark)] transition-colors flex items-center gap-1">
                    <i className="fas fa-cog"></i>
                    {t('classes.manage')}
                  </button>
                }
              />
            </div>
            <div className="space-y-2">
              {project.classes.map((cls, index) => (
                <ClassRow
                  key={cls.id}
                  cls={cls}
                  index={index}
                  active={activeClassId === cls.id}
                  onClick={() => setActiveClassId(cls.id)}
                  projectCount={projectByClass[cls.id] ?? 0}
                />
              ))}
            </div>
          </div>

          <div className="annotix-panel-section">
            <Button
              variant="outline"
              className="w-full annotix-btn annotix-btn-outline"
              onClick={() => navigate(`/projects/${projectId}`)}
            >
              <i className="fas fa-arrow-left mr-2"></i>
              {t('gallery.backToGallery')}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
};

const TtsView = () => {
  const { projectId } = useParams();
  const { setCurrentProjectId } = useUIStore();
  const navigate = useNavigate();

  useEffect(() => {
    if (projectId) setCurrentProjectId(projectId);
  }, [projectId, setCurrentProjectId]);

  if (!projectId) return null;

  return (
    <TtsRecordingMode
      projectId={projectId}
      onBack={() => navigate(`/projects/${projectId}`)}
    />
  );
};

const TimeSeriesView = () => {
  const { projectId, seriesId } = useParams();
  const { setCurrentProjectId, setCurrentTimeSeriesId } = useUIStore();
  
  useEffect(() => {
    if (projectId) setCurrentProjectId(projectId);
    if (seriesId) setCurrentTimeSeriesId(seriesId);
  }, [projectId, seriesId, setCurrentProjectId, setCurrentTimeSeriesId]);

  return <TimeSeriesCanvas />;
};

// --- Main App Component ---

function App() {
  const { addAnnotation } = useAnnotations();
  const [setupComplete, setSetupComplete] = useState<boolean | null>(null);
  const { t } = useTranslation();

  // Initialize keyboard shortcuts
  useKeyboardShortcuts();

  // Initialize P2P event listeners
  useP2pSession();

  // Modo estudio: reabre la sesión si quedó activada y sigue paso e inactividad
  useStudySession();

  // Check if setup is complete
  useEffect(() => {
    invoke<boolean>('is_setup_complete')
      .then(setSetupComplete)
      .catch(() => setSetupComplete(false));
  }, []);

  // Aviso de actualización al arrancar. Comparte el chequeo (y el caché) con el
  // banner de AppLayout: una sola consulta y los mismos números en ambos sitios.
  const { info: updateInfo } = useUpdateCheck();
  const toastedVersion = useRef<string | null>(null);
  useEffect(() => {
    if (setupComplete !== true) return;
    if (!updateInfo?.updateAvailable) return;
    if (toastedVersion.current === updateInfo.latestVersion) return;
    toastedVersion.current = updateInfo.latestVersion;
    toast({
      title: t('app.update.available', { version: updateInfo.latestVersion }),
      description: (
        <a
          href={updateInfo.releaseUrl}
          target="_blank"
          rel="noopener noreferrer"
          className="underline text-[var(--annotix-primary)] hover:opacity-80"
        >
          {t('app.update.download')}
        </a>
      ),
      duration: 15000,
    });
  }, [setupComplete, t, updateInfo]);

  // Handle annotation creation events from tools
  useEffect(() => {
    const handleAnnotationCreated = (e: Event) => {
      const customEvent = e as CustomEvent;
      const { type, data } = customEvent.detail;

      // Get active class ID
      const activeClassId = useUIStore.getState().activeClassId;
      if (activeClassId === null) return;

      // Create annotation with UUID
      const annotation = {
        id: crypto.randomUUID(),
        type,
        classId: activeClassId,
        data,
      };

      addAnnotation(annotation);
    };

    window.addEventListener('annotix:annotation-created', handleAnnotationCreated);
    return () => window.removeEventListener('annotix:annotation-created', handleAnnotationCreated);
  }, [addAnnotation]);

  // Show splash while checking setup
  if (setupComplete === null) {
    return <SplashScreen visible={true} />;
  }

  // Show setup screen if not configured
  if (!setupComplete) {
    return (
      <>
        <SplashScreen visible={false} />
        <SetupScreen onComplete={() => setSetupComplete(true)} />
      </>
    );
  }

  return (
    <TooltipProvider>
      <AppLayout>
        <Routes>
          <Route path="/" element={<ProjectList />} />
          <Route path="/projects/:projectId" element={<ProjectView />} />
          <Route path="/projects/:projectId/images/:imageId" element={<ImageView />} />
          <Route path="/projects/:projectId/audio/:audioId" element={<AudioView />} />
          <Route path="/projects/:projectId/tts" element={<TtsView />} />
          <Route path="/projects/:projectId/timeseries/:seriesId" element={<TimeSeriesView />} />
          <Route path="/projects/:projectId/videos/:videoId" element={<VideoView />} />
          <Route path="/projects/:projectId/team" element={<TeamView />} />
          <Route path="/settings" element={<SettingsPage />} />
          <Route path="*" element={<Navigate to="/" replace />} />
        </Routes>
        <Toaster />
        <ConfirmDialog />
      </AppLayout>
    </TooltipProvider>
  );
}

export default App;
