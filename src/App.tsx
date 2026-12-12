import { audioDir, homeDir, join } from "@tauri-apps/api/path";
import { useEffect, useState } from "react";
import { AudiblePanel } from "./components/AudiblePanel";
import { JobQueue } from "./components/JobQueue";
import { LibraryView } from "./components/LibraryView";
import { MetadataSidebar } from "./components/MetadataSidebar";
import { Toolbar } from "./components/Toolbar";
import { api, type BookDetail, type ScanReport } from "./lib/api";
import { useJobEvents, useJobs } from "./state/jobs";

export default function App() {
  useJobEvents();
  const upsert = useJobs((s) => s.upsert);
  const [selected, setSelected] = useState<number | null>(null);
  const [refreshKey, setRefreshKey] = useState(0);
  const [outDir, setOutDir] = useState<string | null>(null);
  const [convertError, setConvertError] = useState<string | null>(null);
  const [view, setView] = useState<"library" | "audible">("library");

  useEffect(() => {
    // Some Linux setups have no XDG music directory; fall back to the home folder.
    (async () => {
      const base = await audioDir().catch(() => homeDir());
      setOutDir(await join(base, "AudioShelf"));
    })().catch((e) => setConvertError(`Could not resolve output folder: ${String(e)}`));
  }, []);

  const convert = async (book: BookDetail) => {
    if (!outDir) return;
    try {
      const ids = await api.convert([book.id], { outDir, bitrateKbps: 64, overwrite: false });
      ids.forEach((id) =>
        upsert({ id, bookId: book.id, title: book.title, status: "queued", progress: 0, error: null }),
      );
      setConvertError(null);
    } catch (e) {
      setConvertError(String(e));
    }
  };

  return (
    <div className="app">
      <Toolbar
        view={view}
        onView={setView}
        onScanned={(_: ScanReport) => setRefreshKey((k) => k + 1)}
      />
      {convertError && <p className="notice job__error" role="alert">{convertError}</p>}
      {view === "library" ? (
        <div className="shell">
          <main>
            <LibraryView selectedId={selected} onSelect={setSelected} refreshKey={refreshKey} />
          </main>
          <MetadataSidebar bookId={selected} onConvert={convert} />
          <JobQueue />
        </div>
      ) : (
        <AudiblePanel
          onShowLocal={(id) => {
            setSelected(id);
            setView("library");
          }}
        />
      )}
    </div>
  );
}
