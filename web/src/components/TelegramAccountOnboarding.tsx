import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch, getAvailableAgents, UnauthorizedError, OperatorRequiredError, HttpError, ApiError } from '@/lib/api';
import { Button, Card } from '@/components/ui';
import { t } from '@/lib/i18n';

const root = '/api/telegram-account/onboarding';
interface Preview {
  alias: string;
  agent: string;
  native_library: string;
  native_digest: string;
  existing: boolean;
  resumable: boolean;
  saved_credentials: boolean;
  existing_api_id: number | null;
}
interface Status {
  phase: string;
  setup_id: string | null;
  prompt: 'phone' | 'code' | 'password' | null;
  prompt_id: string | null;
  qr_matrix: string[] | null;
  candidate: { alias: string; agent: string; self_id: number; owner_id: number; owner_chat_id: number } | null;
  chat_allowed: boolean;
  voice_allowed?: boolean;
  voice_profiles?: string[];
  voice_restart_required?: boolean;
  verified_username: string | null;
}
const inputClass = 'w-full rounded-[var(--radius-md)] border border-pc-border bg-pc-base px-3 py-2 text-sm text-pc-text';
function post<T = unknown>(path: string, data: unknown): Promise<T> {
  return apiFetch<T>(root + path, { method: 'POST', body: JSON.stringify(data), cache: 'no-store' });
}

/** Real local paired-dashboard wizard. The server owns all prompts, exact
 * candidate IDs and durable consent; secret inputs never use local storage. */
export function TelegramAccountOnboarding() {
  const [status, setStatus] = useState<Status | null>(null);
  const [agents, setAgents] = useState<string[]>([]);
  const [alias, setAlias] = useState('personal');
  const [agent, setAgent] = useState('');
  const [preview, setPreview] = useState<Preview | null>(null);
  const [username, setUsername] = useState('');
  const [apiId, setApiId] = useState('');
  const [apiHash, setApiHash] = useState('');
  const [dbKey, setDbKey] = useState('');
  const [trust, setTrust] = useState(false);
  const [loginMethod, setLoginMethod] = useState<'qr' | 'phone'>('qr');
  const [promptValue, setPromptValue] = useState('');
  const [allowChat, setAllowChat] = useState(false);
  const [voiceProfile, setVoiceProfile] = useState('');
  const [voiceOffer, setVoiceOffer] = useState<string | null>(null);
  const [voiceReviewed, setVoiceReviewed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  const refreshSequence = useRef(0);
  const refresh = useCallback(async () => {
    const sequence = ++refreshSequence.current;
    try {
      const next = await apiFetch<Status>(root + '/status', { cache: 'no-store' });
      if (sequence === refreshSequence.current) setStatus(next);
    } catch (err) {
      if (sequence !== refreshSequence.current) return;
      if (err instanceof UnauthorizedError || err instanceof OperatorRequiredError ||
          ((err instanceof HttpError || err instanceof ApiError) && [401, 403].includes(err.status))) {
        setStatus(null); setPreview(null); setApiHash(''); setDbKey('');
        setPromptValue(''); setTrust(false); setAllowChat(false); setUsername(''); setLoginMethod('qr'); setVoiceProfile(''); setVoiceOffer(null); setVoiceReviewed(false);
      }
      else setStatus(current => current?.phase === 'qr' ? { ...current, qr_matrix: null } : current);
      // Feature-disabled/open/remote dashboards don't expose the interface.
      // Retain current phase only for a transient gateway reload.
    }
  }, []);
  useEffect(() => {
    void refresh();
  }, [refresh]);
  const available = status !== null;
  useEffect(() => {
    if (!available) return;
    const timer = window.setInterval(() => { void refresh(); }, 1500);
    return () => window.clearInterval(timer);
  }, [available, refresh]);
  useEffect(() => {
    if (!available) return;
    let alive = true;
    void getAvailableAgents().then(list => {
      if (!alive) return;
      const enabled = list.filter(a => a.enabled).map(a => a.alias);
      setAgents(enabled);
      const onlyAgent = enabled.length === 1 ? enabled[0] : undefined;
      if (onlyAgent !== undefined) setAgent(onlyAgent);
    }).catch(() => {});
    return () => { alive = false; };
  }, [available]);
  useEffect(() => { setPromptValue(''); }, [status?.prompt_id]);
  useEffect(() => { if (!status?.voice_allowed) { setVoiceOffer(null); setVoiceReviewed(false); } }, [status?.voice_allowed]);
  useEffect(() => { setVoiceProfile(''); }, [status?.setup_id]);
  const action = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError(false);
    try { await work(); } catch { setError(true); }
    finally { setBusy(false); await refresh(); }
  };
  if (!status) return null;

  const phase = status.phase;
  const canStart = phase === 'idle' || phase === 'needs_setup';
  const active = phase === 'connected' || phase === 'needs_consent';
  return (
    <Card className="p-5 space-y-4 max-w-3xl">
      <div>
        <h2 className="text-base font-semibold">{t('telegram_account.title')}</h2>
        <p className="text-sm text-pc-text-muted">{t('telegram_account.description')}</p>
      </div>
      <p className="text-sm font-medium" aria-live="polite">{t('telegram_account.phase.' + phase)}</p>
      {error && <p role="alert" className="text-sm text-status-error">{t('telegram_account.failed')}</p>}
      {canStart && !preview && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          void action(async () => {
            const result = await post<Preview>('/preview', { alias, agent });
            setPreview(result);
            setApiId(result.existing_api_id?.toString() ?? '');
            setTrust(false);
          });
        }}>
          <label className="block text-sm">{t('telegram_account.alias')}<input className={inputClass} value={alias} onChange={e => setAlias(e.target.value)} required maxLength={64} pattern="[A-Za-z0-9_-]+" /></label>
          <label className="block text-sm">{t('telegram_account.agent')}<select className={inputClass} value={agent} onChange={e => setAgent(e.target.value)} required><option value="">—</option>{agents.map(name => <option key={name} value={name}>{name}</option>)}</select></label>
          <Button type="submit" disabled={busy || !alias || !agent}>{t('telegram_account.continue')}</Button>
        </form>
      )}
      {canStart && preview && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          const secrets = { api_hash: preview.saved_credentials ? '' : apiHash, existing_database_key: preview.existing && !preview.saved_credentials ? dbKey : null };
          setApiHash(''); setDbKey('');
          void action(() => post('/begin', {
            alias: preview.alias, agent: preview.agent, owner_username: username, api_id: Number(apiId),
            ...secrets, trusted_library_digest: preview.native_digest, login_method: loginMethod,
          }));
        }}>
          <p className="text-sm">{preview.saved_credentials ? t('telegram_account.repair') : preview.existing ? t('telegram_account.migrate') : preview.resumable ? t('telegram_account.resume') : t('telegram_account.new')}</p>
          <label className="block text-sm">{t('telegram_account.owner_username')}<input className={inputClass} value={username} onChange={e => setUsername(e.target.value)} required maxLength={65} pattern="@?[A-Za-z0-9_]+" autoComplete="off" /></label>
          <label className="block text-sm">{t('telegram_account.api_id')}<input className={inputClass} type="number" min="1" max="2147483647" value={apiId} onChange={e => setApiId(e.target.value)} required readOnly={preview.existing} /></label>
          {!preview.saved_credentials && <label className="block text-sm">{t('telegram_account.api_hash')}<input className={inputClass} type="password" value={apiHash} onChange={e => setApiHash(e.target.value)} required={!preview.resumable} minLength={apiHash ? 32 : undefined} maxLength={32} autoComplete="new-password" /></label>}
          {preview.existing && !preview.saved_credentials && <label className="block text-sm">{t('telegram_account.database_key')}<input className={inputClass} type="password" value={dbKey} onChange={e => setDbKey(e.target.value)} required maxLength={256} autoComplete="new-password" /></label>}
          <fieldset className="space-y-1 text-sm">
            <legend>{t('telegram_account.login_method')}</legend>
            <label className="flex gap-2"><input type="radio" name="telegram-login" checked={loginMethod === 'qr'} onChange={() => setLoginMethod('qr')} />{t('telegram_account.login_qr')}</label>
            <label className="flex gap-2"><input type="radio" name="telegram-login" checked={loginMethod === 'phone'} onChange={() => setLoginMethod('phone')} />{t('telegram_account.login_phone')}</label>
          </fieldset>
          <p className="text-xs text-pc-text-muted">{t('telegram_account.storage')}</p>
          <div className="rounded border border-pc-border p-3 text-sm break-all">
            <div>{preview.native_library}</div><div className="font-mono text-xs">SHA-256: {preview.native_digest}</div>
          </div>
          <label className="flex gap-2 text-sm"><input type="checkbox" checked={trust} onChange={e => setTrust(e.target.checked)} />{t('telegram_account.trust')}</label>
          <div className="flex gap-2"><Button type="submit" disabled={busy || !trust}>{t('telegram_account.connect')}</Button><Button variant="ghost" onClick={() => { setPreview(null); setApiHash(''); setDbKey(''); }}>{t('telegram_account.back')}</Button></div>
        </form>
      )}
      {phase === 'qr' && status.qr_matrix && (
        <div className="space-y-2">
          <p className="text-sm">{t('telegram_account.qr_scan')}</p>
          <LoginQr rows={status.qr_matrix} />
        </div>
      )}
      {phase === 'login' && status.setup_id && status.prompt && status.prompt_id && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          const value = promptValue;
          setPromptValue('');
          void action(() => post('/answer', { setup_id: status.setup_id, prompt_id: status.prompt_id, value }));
        }}>
          <label className="block text-sm">{t('telegram_account.prompt.' + status.prompt)}<input className={inputClass} type="password" autoComplete="off" value={promptValue} onChange={e => setPromptValue(e.target.value)} required maxLength={256} /></label>
          <Button type="submit" disabled={busy || !promptValue}>{t('telegram_account.continue')}</Button>
        </form>
      )}
      {phase === 'confirm_owner' && status.candidate && status.setup_id && (
        <div className="space-y-3">
          <div className="text-sm rounded border border-pc-border p-3">
            <p>{t('telegram_account.self_id')}: {status.candidate.self_id}</p>
            <p>{t('telegram_account.owner_username')}: {status.verified_username}</p>
            <p>{t('telegram_account.owner_id')}: {status.candidate.owner_id}</p>
            <p>{t('telegram_account.chat_id')}: {status.candidate.owner_chat_id}</p>
            <p>{t('telegram_account.agent')}: {status.candidate.agent}</p>
          </div>
          <label className="flex gap-2 text-sm"><input type="checkbox" checked={allowChat} onChange={e => setAllowChat(e.target.checked)} />{t('telegram_account.remember_chat')}</label>
          {!!status.voice_profiles?.length && (
            <label className="block text-sm">{t('telegram_account.voice_profile')}
              <select className={inputClass} value={voiceProfile} onChange={e => setVoiceProfile(e.target.value)}>
                <option value="">{t('telegram_account.voice_disabled')}</option>
                {status.voice_profiles.map(profile => <option key={profile} value={profile}>{profile}</option>)}
              </select>
            </label>
          )}
          <Button disabled={busy || (!!voiceProfile && !status.voice_profiles?.includes(voiceProfile))} onClick={() => void action(() => post('/confirm', { setup_id: status.setup_id, allow_chat: allowChat, ...(voiceProfile ? { voice_profile: voiceProfile } : {}) }))}>{t('telegram_account.finish')}</Button>
        </div>
      )}
      {status.setup_id && ['connecting', 'login', 'qr', 'confirm_owner'].includes(phase) && (
        <Button variant="ghost" disabled={busy} onClick={() => void action(() => post('/cancel', { setup_id: status.setup_id }))}>{t('telegram_account.cancel')}</Button>
      )}
      {active && status.candidate && (
        <div className="space-y-2">
          <p className="text-sm">{t('telegram_account.owner_id')}: {status.candidate.owner_id} · {t('telegram_account.agent')}: {status.candidate.agent}</p>
          <label className="flex gap-2 text-sm"><input type="checkbox" checked={status.chat_allowed} disabled={busy} onChange={e => { const value = e.target.checked; void action(() => post('/consent', { allow_chat: value })); }} />{t('telegram_account.remember_chat')}</label>
          {status.voice_allowed ? (
            <div className="space-y-2 border-t border-pc-border pt-2">
              <p className="text-sm">{t('telegram_account.voice_enabled')}</p>
              <div className="flex flex-wrap gap-2">
                <Button disabled={busy} onClick={() => void action(async () => { setVoiceOffer(null); const reply = await post<{offer_id: string | null}>('/voice-review', {}); setVoiceOffer(reply.offer_id); setVoiceReviewed(true); })}>{t('telegram_account.voice_review')}</Button>
                <Button variant="ghost" disabled={busy} onClick={() => void action(async () => { setVoiceOffer(null); setVoiceReviewed(false); await post('/voice-revoke', {}); })}>{t('telegram_account.voice_revoke')}</Button>
              </div>
              {voiceReviewed && !voiceOffer && <p className="text-xs">{t('telegram_account.voice_no_offer')}</p>}
              {voiceOffer && <div className="flex gap-2">
                <Button disabled={busy} onClick={() => { const offer_id = voiceOffer; setVoiceOffer(null); setVoiceReviewed(false); void action(() => post('/voice-decision', {offer_id, accept: true})); }}>{t('telegram_account.voice_accept')}</Button>
                <Button variant="ghost" disabled={busy} onClick={() => { const offer_id = voiceOffer; setVoiceOffer(null); setVoiceReviewed(false); void action(() => post('/voice-decision', {offer_id, accept: false})); }}>{t('telegram_account.voice_decline')}</Button>
              </div>}
            </div>
          ) : status.voice_restart_required ? (
            <div className="space-y-2">
              <p className="text-sm">{t('telegram_account.voice_restart_required')}</p>
              <Button variant="ghost" disabled={busy} onClick={() => void action(() => post('/voice-revoke', {}))}>{t('telegram_account.voice_revoke')}</Button>
            </div>
          ) : status.voice_profiles?.length ? (
            <div className="space-y-2">
              <label className="block text-sm">{t('telegram_account.voice_profile')}
                <select className={inputClass} value={voiceProfile} onChange={e => setVoiceProfile(e.target.value)}>
                  <option value="">{t('telegram_account.voice_disabled')}</option>
                  {status.voice_profiles.map(profile => <option key={profile} value={profile}>{profile}</option>)}
                </select>
              </label>
              <Button disabled={busy || !voiceProfile || !status.voice_profiles.includes(voiceProfile)} onClick={() => void action(async () => { await post('/voice-enable', {voice_profile:voiceProfile}); setVoiceProfile(''); })}>{t('telegram_account.voice_enable')}</Button>
            </div>
          ) : <p className="text-xs text-pc-text-muted">{t('telegram_account.voice_later')}</p>}
        </div>
      )}
    </Card>
  );
}

/** The native owner supplies only the QR module matrix. No external image or
 * URL is created; this SVG includes the standard four-module quiet zone. */
function LoginQr({ rows }: { rows: string[] }) {
  const width = rows.length;
  if (width < 21 || width > 177 || rows.some(row => row.length !== width || /[^01]/.test(row))) return null;
  const path = rows.flatMap((row, y) => Array.from(row, (bit, x) => bit === '1' ? `M${x + 4} ${y + 4}h1v1h-1z` : '')).join('');
  const size = width + 8;
  return <svg role="img" aria-label={t('telegram_account.login_qr')} className="w-64 max-w-full h-auto" viewBox={`0 0 ${size} ${size}`} shapeRendering="crispEdges">
    <rect width={size} height={size} fill="white" /><path d={path} fill="black" />
  </svg>;
}
