import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type BookSummary = {
  id: number;
  title: string;
  author: string;
  narrator: string;
  durationMs: number | null;
  coverPath: string | null;
  missing: boolean;
};

export type ChapterRow = { idx: number; startMs: number; endMs: number; title: string };

export type BookDetail = {
  id: number;
  title: string;
  author: string;
  narrator: string;
  series: string | null;
  seriesIndex: number | null;
  description: string | null;
  codec: string | null;
  bitrateBps: number | null;
  durationMs: number | null;
  chapters: ChapterRow[];
};

export type ScanReport = { filesSeen: number; filesProbed: number; books: number };

export type ConvertOpts = { outDir: string; bitrateKbps: number; overwrite: boolean };

export type JobEvent = {
  id: number;
  status: "queued" | "running" | "done" | "failed" | "cancelled";
  progress: number; // 0..1
  error: string | null;
};

export const api = {
  search: (query: string, offset = 0, limit = 120) =>
    invoke<BookSummary[]>("search_books", { query, offset, limit }),
  getBook: (id: number) => invoke<BookDetail | null>("get_book", { id }),
  scan: (roots: string[]) => invoke<ScanReport>("scan_library", { roots }),
  convert: (bookIds: number[], opts: ConvertOpts) =>
    invoke<number[]>("enqueue_convert", { bookIds, opts }),
  cancel: (jobId: number) => invoke<void>("cancel_job", { jobId }),
};

/** Subscribes to backend job events. Returns a promise of the unlisten function. */
export const onJobProgress = (cb: (e: JobEvent) => void) =>
  listen<JobEvent>("job://progress", (e) => cb(e.payload));

/** Human-readable duration, e.g. "1h 05m" or "4:07". */
export function formatDuration(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return "—";
  const total = Math.floor(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return h > 0 ? `${h}h ${String(m).padStart(2, "0")}m` : `${m}:${String(s).padStart(2, "0")}`;
}

// ---- Audible account and catalog (no audio download) ----

export type Marketplace = { countryCode: string; name: string; domain: string; marketplaceId: string };

export type AudibleAccount = {
  id: number;
  countryCode: string;
  withUsername: boolean;
  displayName: string | null;
  deviceName: string | null;
  state: "registered" | "needs_reauth";
  createdAt: number;
  lastSyncAt: number | null;
  lastError: string | null;
  itemCount: number;
};

export type LoginStart = { loginId: string; url: string };

export type SyncReport = { pages: number; items: number; added: number; removed: number; retries: number };

export type CatalogItem = {
  accountId: number;
  asin: string;
  title: string;
  subtitle: string | null;
  authors: string;
  narrators: string;
  series: { title: string; sequence: string | null }[];
  runtimeMin: number | null;
  releaseDate: string | null;
  purchaseDate: string | null;
  coverUrl: string | null;
  hasPdf: boolean;
  isFinished: boolean | null;
  percentComplete: number | null;
  removed: boolean;
  /** Matching local DRM-free book (same title and author), if scanned. */
  localBookId: number | null;
  /** "asin" when the local file carries the same ASIN, "title" for a title and author match. */
  matchKind: "asin" | "title" | null;
  /** Local copy of the cover (app data folder), once saved. */
  coverPath: string | null;
};

export type CoverReport = { saved: number; failed: number };

export type CatalogQuery = {
  accountId?: number | null;
  query?: string;
  includeRemoved?: boolean;
  /** Only books with no matching local copy. */
  notOnDisk?: boolean;
  offset?: number;
  limit?: number;
};

/** Username sign-in exists only for these stores. */
export const USERNAME_LOGIN_DOMAINS = ["com", "co.uk", "de"];

export const audible = {
  marketplaces: () => invoke<Marketplace[]>("audible_marketplaces"),
  startLogin: (countryCode: string, withUsername: boolean) =>
    invoke<LoginStart>("audible_start_login", { countryCode, withUsername }),
  cancelLogin: (loginId: string) => invoke<void>("audible_cancel_login", { loginId }),
  finishLogin: (loginId: string, url: string) =>
    invoke<AudibleAccount>("audible_finish_login", { loginId, url }),
  accounts: () => invoke<AudibleAccount[]>("audible_accounts"),
  sync: (accountId: number) => invoke<SyncReport>("audible_sync", { accountId }),
  cancelSync: (accountId: number) => invoke<void>("audible_cancel_sync", { accountId }),
  cacheCovers: (accountId: number) => invoke<CoverReport>("audible_cache_covers", { accountId }),
  items: (query: CatalogQuery) => invoke<CatalogItem[]>("audible_items", { query }),
  removeAccount: (accountId: number, deregister: boolean, force: boolean) =>
    invoke<void>("audible_remove_account", { accountId, deregister, force }),
  openItem: (accountId: number, asin: string) => invoke<void>("audible_open_item", { accountId, asin }),
};

/** "10h 15m" from minutes. */
export function formatMinutes(min: number | null | undefined): string {
  if (min == null || !Number.isFinite(min)) return "—";
  const h = Math.floor(min / 60);
  const m = Math.round(min % 60);
  return h > 0 ? `${h}h ${String(m).padStart(2, "0")}m` : `${m}m`;
}
