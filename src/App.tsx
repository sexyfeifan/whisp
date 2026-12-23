import { Mic, Moon, Settings, Sun } from "lucide-react";
import { useApp, type AppState } from "./hooks/useApp";
import { OnboardingPage } from "./pages/OnboardingPage";
import { SettingsPage } from "./pages/SettingsPage";
import { DiagnosticsPage } from "./pages/DiagnosticsPage";
import { HistoryPage } from "./pages/HistoryPage";
import { Skeleton } from "./components/ui/skeleton";
import { StatsPage } from "./pages/StatsPage";
import { AboutPage } from "./pages/AboutPage";
import { isLinux } from "./lib/constants";

function WorkspaceHeader({ darkMode, setDarkMode, flushAutoSave, setView, startRecording, m }: AppState) {
  const appearanceLabel = darkMode ? m.lightMode : m.darkMode;

  return (
    <header className="workspace-header">
      <div className="workspace-brand">
        <span className="workspace-brand-mark" aria-hidden="true" />
        Whisp
      </div>
      <div className="workspace-header-actions">
        {isLinux && (
          <button type="button" className="workspace-header-button" onClick={() => void startRecording()}>
            <Mic size={15} aria-hidden="true" />
            {m.startManualRecording}
          </button>
        )}
        <button
          type="button"
          className="workspace-header-button"
          aria-label={appearanceLabel}
          title={appearanceLabel}
          onClick={() => setDarkMode((active) => !active)}
        >
          {darkMode ? <Sun size={15} aria-hidden="true" /> : <Moon size={15} aria-hidden="true" />}
        </button>
        <button
          type="button"
          className="workspace-header-button"
          onClick={async () => {
            if (await flushAutoSave()) setView("settings");
          }}
        >
          <Settings size={15} aria-hidden="true" />
          {m.settings}
        </button>
      </div>
    </header>
  );
}

function App() {
  const app = useApp();
  const { view, settings } = app;

  if (!settings) {
    return (
      <div className="workspace-frame" aria-busy="true">
        <div className="workspace-header">
          <Skeleton className="h-4 w-16" />
        </div>
        <div className="flex min-h-0 flex-1">
          <div className="hidden w-[27%] shrink-0 border-r border-[hsl(var(--sidebar-border))] bg-[hsl(var(--sidebar-bg))] p-4 sm:block">
            <Skeleton className="mb-4 h-5 w-24" />
            <Skeleton className="h-8 w-full" />
          </div>
          <div className="flex-1 space-y-4 p-6">
            <Skeleton className="h-8 w-40" />
            <Skeleton className="h-4 w-full max-w-xl" />
            <Skeleton className="h-4 w-2/3 max-w-md" />
          </div>
        </div>
      </div>
    );
  }

  switch (view) {
    case "onboarding":
      return <OnboardingPage {...app} />;
    case "stats":
      return <StatsPage {...app} />;
    case "settings":
      return <SettingsPage {...app} />;
    case "diagnostics":
      return <DiagnosticsPage {...app} />;
    case "about":
      return <AboutPage {...app} />;
    default:
      return (
        <div className="workspace-frame">
          <WorkspaceHeader {...app} />
          <HistoryPage {...app} />
        </div>
      );
  }
}

export default App;
