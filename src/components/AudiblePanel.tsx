import { convertFileSrc } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  audible,
  formatMinutes,
  USERNAME_LOGIN_DOMAINS,
  type AudibleAccount,
  type CatalogItem,
  type LoginStart,
  type Marketplace,
} from "../lib/api";

const PAGE = 200;

/** Sign-in (system browser + paste-back), accounts, and the synced catalog. */
export function AudiblePanel({ onShowLocal }: { onShowLocal: (bookId: number) => void }) {
  const [accounts, setAccounts] = useState<AudibleAccount[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [catalogKey, setCatalogKey] = useState(0);

  const reload = useCallback(async () => {
    try {
      setAccounts(await audible.accounts());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  return (
    <div className="audible">
      <aside className="audible__side">
        <SignIn
          onAdded={async () => {
            await reload();
            setCatalogKey((k) => k + 1);
          }}
        />
        <h2>Accounts</h2>
        {accounts.length === 0 && <p className="muted">No Audible accounts yet.</p>}
        <ul className="account-list">
          {accounts.map((a) => (
            <AccountRow
              key={a.id}
              account={a}
              onChanged={async () => {
                await reload();
                setCatalogKey((k) => k + 1);
              }}
              onError={setError}
            />
          ))}
        </ul>
        {error && (
          <p className="job__error" role="alert">
            {error}
          </p>
        )}
        <p className="muted small">
          AudioShelf lists your Audible library here. Listening stays in Audible&apos;s apps; use
          “Open in Audible” on a book.
        </p>
      </aside>
      <Catalog refreshKey={catalogKey} onShowLocal={onShowLocal} />
    </div>
  );
}

function SignIn({ onAdded }: { onAdded: () => Promise<void> }) {
  const [markets, setMarkets] = useState<Marketplace[]>([]);
  const [country, setCountry] = useState("us");
  const [withUsername, setWithUsername] = useState(false);
  const [pending, setPending] = useState<LoginStart | null>(null);
  const [pasted, setPasted] = useState("");
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);

  useEffect(() => {
    audible.marketplaces().then(setMarkets, (e) => setMessage(String(e)));
  }, []);

  const domain = markets.find((m) => m.countryCode === country)?.domain ?? "";
  const usernameAllowed = USERNAME_LOGIN_DOMAINS.includes(domain);

  const start = async () => {
    setMessage(null);
    try {
      const s = await audible.startLogin(country, withUsername && usernameAllowed);
      setPending(s);
      setPasted("");
    } catch (e) {
      setMessage(String(e));
    }
  };

  const finish = async () => {
    if (!pending) return;
    setBusy(true);
    setMessage(null);
    try {
      const acct = await audible.finishLogin(pending.loginId, pasted);
      setPending(null);
      setMessage(`Signed in as ${acct.displayName ?? "your account"}. Click Sync to load your library.`);
      await onAdded();
    } catch (e) {
      setMessage(String(e));
      // A rejected registration consumes the sign-in; an unreadable paste does not.
      if (!String(e).includes("not the address")) setPending(null);
    } finally {
      setBusy(false);
    }
  };

  const cancel = () => {
    if (pending) void audible.cancelLogin(pending.loginId);
    setPending(null);
  };

  return (
    <section className="signin">
      <h2>Add an Audible account</h2>
      {!pending ? (
        <>
          <label className="field">
            Store
            <select value={country} onChange={(e) => setCountry(e.target.value)}>
              {markets.map((m) => (
                <option key={m.countryCode} value={m.countryCode}>
                  {m.name} (audible.{m.domain})
                </option>
              ))}
            </select>
          </label>
          <label className={`check ${usernameAllowed ? "" : "muted"}`}>
            <input
              type="checkbox"
              checked={withUsername && usernameAllowed}
              disabled={!usernameAllowed}
              onChange={(e) => setWithUsername(e.target.checked)}
            />
            Sign in with an Audible username (not an Amazon account)
          </label>
          <button type="button" className="primary" onClick={start}>
            Sign in with browser
          </button>
        </>
      ) : (
        <ol className="steps">
          <li>
            Sign in on the page that just opened in your browser. If none opened,{" "}
            <button type="button" className="link" onClick={() => void navigator.clipboard.writeText(pending.url)}>
              copy the sign-in link
            </button>{" "}
            and open it yourself.
          </li>
          <li>
            After sign-in the browser shows an error or blank page. That is expected. Copy the whole address from
            the address bar.
          </li>
          <li>
            <label className="field">
              Paste it here
              <input
                className="search"
                value={pasted}
                onChange={(e) => setPasted(e.target.value)}
                placeholder="https://www.amazon…/ap/maplanding?…"
                spellCheck={false}
                autoComplete="off"
              />
            </label>
            <div className="row">
              <button type="button" className="primary" onClick={finish} disabled={busy || !pasted.trim()}>
                {busy ? "Registering…" : "Finish sign-in"}
              </button>
              <button type="button" onClick={cancel} disabled={busy}>
                Cancel
              </button>
            </div>
          </li>
        </ol>
      )}
      {message && <p role="status">{message}</p>}
    </section>
  );
}

function AccountRow({
  account: a,
  onChanged,
  onError,
}: {
  account: AudibleAccount;
  onChanged: () => Promise<void>;
  onError: (e: string | null) => void;
}) {
  const [syncing, setSyncing] = useState(false);
  const [status, setStatus] = useState<string | null>(null);

  const sync = async () => {
    setSyncing(true);
    onError(null);
    setStatus("Syncing…");
    try {
      const r = await audible.sync(a.id);
      const summary = `${r.items} books, ${r.added} new, ${r.removed} no longer listed.`;
      setStatus(`${summary} Saving covers…`);
      await onChanged();
      try {
        const c = await audible.cacheCovers(a.id);
        setStatus(c.failed ? `${summary} ${c.failed} covers could not be saved.` : summary);
      } catch (e) {
        setStatus(`${summary} Covers: ${String(e)}`);
      }
    } catch (e) {
      setStatus(null);
      onError(String(e));
    } finally {
      setSyncing(false);
      await onChanged();
    }
  };

  const remove = async () => {
    if (!window.confirm("Remove this account from AudioShelf and sign this device out of your Amazon account?"))
      return;
    try {
      await audible.removeAccount(a.id, true, false);
    } catch (e) {
      if (!window.confirm(`Amazon could not remove the device (${String(e)}). Remove it from AudioShelf anyway?`))
        return;
      await audible.removeAccount(a.id, false, true);
    }
    await onChanged();
  };

  return (
    <li className="account">
      <div className="account__name">
        {a.displayName ?? "Audible account"} <span className="muted">({a.countryCode.toUpperCase()})</span>
      </div>
      <div className="muted small">
        {a.itemCount} books
        {a.lastSyncAt ? ` · synced ${new Date(a.lastSyncAt).toLocaleString()}` : " · never synced"}
      </div>
      {a.state === "needs_reauth" && (
        <p className="job__error small">Audible no longer accepts this sign-in. Remove it and sign in again.</p>
      )}
      {a.lastError && a.state !== "needs_reauth" && <p className="job__error small">{a.lastError}</p>}
      <div className="row">
        {syncing ? (
          <button type="button" onClick={() => void audible.cancelSync(a.id)}>
            Stop
          </button>
        ) : (
          <button type="button" onClick={sync} disabled={a.state === "needs_reauth"}>
            Sync
          </button>
        )}
        <button type="button" onClick={remove} disabled={syncing}>
          Remove
        </button>
      </div>
      {status && (
        <p className="muted small" role="status">
          {status}
        </p>
      )}
    </li>
  );
}

function Catalog({
  refreshKey,
  onShowLocal,
}: {
  refreshKey: number;
  onShowLocal: (bookId: number) => void;
}) {
  const [query, setQuery] = useState("");
  const [notOnDisk, setNotOnDisk] = useState(false);
  const [items, setItems] = useState<CatalogItem[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);

  // Fresh first page whenever the search changes; stale responses are dropped.
  useEffect(() => {
    const mine = ++seq.current;
    const t = setTimeout(() => {
      audible.items({ query, notOnDisk, offset: 0, limit: PAGE }).then(
        (r) => mine === seq.current && (setItems(r), setHasMore(r.length === PAGE), setError(null)),
        (e) => mine === seq.current && setError(String(e)),
      );
    }, 200);
    return () => clearTimeout(t);
  }, [query, notOnDisk, refreshKey]);

  const loadMore = () => {
    const mine = seq.current;
    audible.items({ query, notOnDisk, offset: items.length, limit: PAGE }).then(
      (r) => mine === seq.current && (setItems((prev) => [...prev, ...r]), setHasMore(r.length === PAGE)),
      (e) => mine === seq.current && setError(String(e)),
    );
  };


  return (
    <main className="library">
      <input
        className="search"
        type="search"
        placeholder="Search your Audible library"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        aria-label="Search your Audible library"
      />
      <label className="check">
        <input type="checkbox" checked={notOnDisk} onChange={(e) => setNotOnDisk(e.target.checked)} />
        Only books without a copy in My files
      </label>
      {error && <p className="job__error">{error}</p>}
      {items.length === 0 && !error && (
        <p className="muted">
          {query || notOnDisk ? "No matching books." : "Nothing here yet. Sign in and sync an account."}
        </p>
      )}
      <ul className="catalog">
        {items.map((i) => (
          <li key={`${i.accountId}:${i.asin}`} className="catalog__item">
            {i.coverPath || i.coverUrl ? (
              <img
                src={i.coverPath ? convertFileSrc(i.coverPath) : i.coverUrl!}
                alt=""
                loading="lazy"
                referrerPolicy="no-referrer"
              />
            ) : (
              <div className="cover-fallback" aria-hidden>
                📖
              </div>
            )}
            <div className="catalog__text">
              <div className="card__title">
                {i.title}
                {i.localBookId != null && (
                  <span
                    className="badge"
                    title={
                      i.matchKind === "asin"
                        ? "A file in My files carries this book's ASIN"
                        : "A book in My files has the same title and author"
                    }
                  >
                    On disk
                  </span>
                )}
              </div>
              {i.subtitle && <div className="card__meta">{i.subtitle}</div>}
              <div className="card__meta">{i.authors}</div>
              {i.series.length > 0 && (
                <div className="card__meta">
                  {i.series.map((s) => (s.sequence ? `${s.title} #${s.sequence}` : s.title)).join(" · ")}
                </div>
              )}
              <div className="card__meta">
                {formatMinutes(i.runtimeMin)}
                {i.isFinished ? " · finished" : i.percentComplete ? ` · ${Math.round(i.percentComplete)}%` : ""}
              </div>
            </div>
            <div className="catalog__actions">
              {i.localBookId != null && (
                <button type="button" onClick={() => onShowLocal(i.localBookId!)}>
                  Show in My files
                </button>
              )}
              <button type="button" onClick={() => void audible.openItem(i.accountId, i.asin)}>
                Open in Audible
              </button>
            </div>
          </li>
        ))}
      </ul>
      {hasMore && (
        <button type="button" className="load-more" onClick={loadMore}>
          Load more
        </button>
      )}
    </main>
  );
}
