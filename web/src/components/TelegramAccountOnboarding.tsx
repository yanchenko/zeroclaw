import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch, getAvailableAgents, UnauthorizedError, OperatorRequiredError, HttpError, ApiError } from '@/lib/api';
import { AUTH_EVENTS } from '@/lib/auth';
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
interface Candidate {
  alias: string;
  agent: string;
  self_id: number;
  owner_id: number;
  owner_chat_id: number;
  account_generation?: number;
  voice_provider?: string | null;
}
interface Status {
  phase: string;
  setup_id: string | null;
  prompt: 'phone' | 'code' | 'password' | null;
  prompt_id: string | null;
  qr_matrix: string[] | null;
  candidate: Candidate | null;
  chat_allowed: boolean;
  voice_allowed?: boolean;
  voice_available?: boolean;
  voice_restart_required?: boolean;
  transcript?: { enabled: boolean; last_call_id: string | null } | null;
  verified_username: string | null;
}
const phases = new Set(['idle', 'needs_setup', 'connecting', 'login', 'qr', 'confirm_owner',
  'starting', 'verifying', 'connected', 'needs_consent', 'needs_reverification', 'restart_required', 'unavailable']);
const inputClass = 'w-full rounded-[var(--radius-md)] border border-pc-border bg-pc-base px-3 py-2 text-sm text-pc-text';
function post<T = unknown>(path: string, data: unknown): Promise<T> {
  return apiFetch<T>(root + path, { method: 'POST', body: JSON.stringify(data), cache: 'no-store' });
}
function forbidden(error: unknown): boolean {
  return error instanceof UnauthorizedError || error instanceof OperatorRequiredError ||
    ((error instanceof HttpError || error instanceof ApiError) && [401, 403, 404].includes(error.status));
}
function validCandidate(candidate: Candidate | null): candidate is Candidate {
  return !!candidate && typeof candidate.alias === 'string' && typeof candidate.agent === 'string' &&
    [candidate.self_id, candidate.owner_id, candidate.owner_chat_id].every(id => Number.isSafeInteger(id) && id > 0);
}

interface ReviewedIncomingOffer {
  offerId: string;
  scope: string;
}
function namedGptProvider(candidate: Candidate): boolean {
  return typeof candidate.voice_provider === 'string' && /^gpt_live\.[a-z0-9][a-z0-9_-]{0,62}$/.test(candidate.voice_provider);
}
function incomingVoiceScope(status: Status): string | null {
  const candidate = status.candidate;
  if (!['connected', 'needs_consent'].includes(status.phase) || !validCandidate(candidate) ||
      !namedGptProvider(candidate) || status.voice_allowed !== true || status.voice_available !== true ||
      status.voice_restart_required !== false) return null;
  // Only a UI snapshot key. The opaque offer ID and server actor still
  // authorize the actual generation, owner, provider and native call.
  return JSON.stringify([candidate.alias, candidate.agent, candidate.account_generation,
    candidate.self_id, candidate.owner_id, candidate.owner_chat_id, candidate.voice_provider]);
}

interface TranscriptTurn {
  role: 'caller' | 'assistant';
  text: string;
  finalized: boolean;
  sequence: number;
}
interface SummaryModel {
  provider_ref: string;
  model: string;
}
interface SummaryRoute extends SummaryModel {
  revision: string;
}
interface SummaryAttempt extends SummaryModel {
  result: string | null;
  in_flight: boolean;
}
interface TranscriptSnapshot {
  call_id: string;
  turns: TranscriptTurn[];
  gap: boolean;
  interrupted: boolean;
  missing_caller: boolean;
  missing_assistant: boolean;
  coverage_unknown: boolean;
  summary_attempt: SummaryAttempt | null;
}
interface TranscriptStatus {
  enabled: boolean;
  last: TranscriptSnapshot | null;
  expires_in_secs: number;
  summary_route: SummaryRoute | null;
}
interface TranscriptDisplay {
  scope: string;
  last: TranscriptSnapshot | null;
  summaryRoute?: SummaryRoute | null;
  expiresAt?: number;
}
function transcriptScope(status: Status | null): string | null {
  const generation = status?.candidate?.account_generation;
  const voiceScope = status && incomingVoiceScope(status);
  const capture = status?.transcript;
  if (!voiceScope || typeof generation !== 'number' || !Number.isSafeInteger(generation) || generation <= 0 ||
      !capture || typeof capture.enabled !== 'boolean' ||
      (capture.last_call_id !== null && (!capture.enabled || typeof capture.last_call_id !== 'string' ||
        !capture.last_call_id || capture.last_call_id.length > 128))) return null;
  return JSON.stringify([voiceScope, capture.enabled, capture.last_call_id]);
}
function validSummaryModel(value: unknown): value is SummaryModel {
  if (!value || typeof value !== 'object') return false;
  const model = value as SummaryModel;
  return [model.provider_ref, model.model].every(field => typeof field === 'string' && field.length > 0 && new TextEncoder().encode(field).length <= 256);
}
function parseTranscript(value: unknown): TranscriptStatus {
  if (!value || typeof value !== 'object') throw new Error('invalid transcript');
  const result = value as TranscriptStatus;
  if (typeof result.enabled !== 'boolean' || !Number.isSafeInteger(result.expires_in_secs) ||
      result.expires_in_secs < 0 || result.expires_in_secs > 1800) throw new Error('invalid transcript');
  const route = result.summary_route;
  if (route !== null && (!validSummaryModel(route) || typeof route.revision !== 'string' ||
      !route.revision || new TextEncoder().encode(route.revision).length > 128)) throw new Error('invalid summary route');
  if (result.last === null) {
    if (result.expires_in_secs !== 0) throw new Error('invalid transcript expiry');
    return result;
  }
  const last = result.last;
  if (!result.enabled || result.expires_in_secs === 0 || !last || typeof last !== 'object' ||
      typeof last.call_id !== 'string' || !last.call_id || last.call_id.length > 128 ||
      !Array.isArray(last.turns) || last.turns.length > 256 ||
      [last.gap, last.interrupted, last.missing_caller, last.missing_assistant, last.coverage_unknown]
        .some(flag => typeof flag !== 'boolean')) throw new Error('invalid transcript');
  let previous = -1;
  let bytes = 0;
  const encoder = new TextEncoder();
  for (const turn of last.turns) {
    if (!turn || !['caller', 'assistant'].includes(turn.role) ||
        typeof turn.text !== 'string' || typeof turn.finalized !== 'boolean' ||
        !Number.isSafeInteger(turn.sequence) || turn.sequence <= previous) throw new Error('invalid transcript turn');
    previous = turn.sequence;
    bytes += encoder.encode(turn.text).length;
    if (bytes > 65536) throw new Error('invalid transcript size');
  }
  const attempt = last.summary_attempt;
  if (attempt !== null && (!validSummaryModel(attempt) || typeof attempt.in_flight !== 'boolean' ||
      (attempt.result !== null && (attempt.in_flight || typeof attempt.result !== 'string' ||
        encoder.encode(attempt.result).length > 8192)))) throw new Error('invalid summary attempt');
  return result;
}

/** Local paired-dashboard wizard. Only the server can authorize a setup ID,
 * prompt, exact enrollment, or Chat/Voice grant. Credentials are write-only React
 * state, cleared at submission or authorization loss; no local persistence. */
export function TelegramAccountOnboarding() {
  const [status, setStatus] = useState<Status | null>(null);
  const [fresh, setFresh] = useState(false);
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
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [authVersion, setAuthVersion] = useState(0);
  const refreshSequence = useRef(0);
  const authorityGeneration = useRef(0);
  const statusRequest = useRef<AbortController | null>(null);
  const busyRef = useRef(false);
  const freshRef = useRef(false);
  const statusSnapshot = useRef<Status | null>(null);
  const incomingScopeRef = useRef<string | null>(null);
  const incomingOfferRef = useRef<ReviewedIncomingOffer | null>(null);
  const [incomingOffer, setIncomingOffer] = useState<ReviewedIncomingOffer | null>(null);
  const [incomingNotice, setIncomingNotice] = useState<'none' | 'accepted' | 'declined' | null>(null);
  const transcriptScopeRef = useRef<string | null>(null);
  const transcriptRequest = useRef<AbortController | null>(null);
  const transcriptTimer = useRef<number | null>(null);
  const [transcriptDisplay, setTranscriptDisplay] = useState<TranscriptDisplay | null>(null);

  const clearIncoming = useCallback(() => {
    incomingScopeRef.current = null;
    incomingOfferRef.current = null;
    setIncomingOffer(null);
    setIncomingNotice(null);
  }, []);

  const clearTranscript = useCallback(() => {
    transcriptScopeRef.current = null;
    transcriptRequest.current?.abort();
    transcriptRequest.current = null;
    if (transcriptTimer.current !== null) window.clearTimeout(transcriptTimer.current);
    transcriptTimer.current = null;
    setTranscriptDisplay(null);
  }, []);

  const clearInputs = useCallback(() => {
    setPreview(null); setApiId(''); setApiHash(''); setDbKey('');
    setPromptValue(''); setTrust(false); setAllowChat(false); setUsername(''); setLoginMethod('qr');
    clearIncoming(); clearTranscript();
  }, [clearIncoming, clearTranscript]);
  const invalidate = useCallback(() => {
    authorityGeneration.current++;
    setAuthVersion(authorityGeneration.current);
    refreshSequence.current++;
    statusRequest.current?.abort();
    statusRequest.current = null;
    busyRef.current = false;
    freshRef.current = false;
    statusSnapshot.current = null;
    setBusy(false); setFresh(false); setStatus(null); setError(false);
    setAgents([]); setAgent(''); setAlias('personal'); clearInputs();
  }, [clearInputs]);
  const refresh = useCallback(async (replacePending = false) => {
    if (busyRef.current || (!replacePending && statusRequest.current && !statusRequest.current.signal.aborted)) return;
    const sequence = ++refreshSequence.current;
    const generation = authorityGeneration.current;
    statusRequest.current?.abort();
    const controller = new AbortController();
    statusRequest.current = controller;
    const current = () => sequence === refreshSequence.current && generation === authorityGeneration.current;
    try {
      // AbortSignal prevents apiFetch's GET coalescer from reusing an older
      // pre-mutation or pre-authorization response.
      const next = await apiFetch<Status>(root + '/status', { cache: 'no-store', signal: controller.signal });
      if (!current()) return;
      if (!next || !phases.has(next.phase)) throw new Error('invalid setup status');
      if (next.phase === 'unavailable') {
        statusSnapshot.current = null;
        clearInputs();
        setStatus({phase:'unavailable',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,chat_allowed:false,verified_username:null});
      } else {
        if (incomingScopeRef.current !== null && incomingScopeRef.current !== incomingVoiceScope(next)) clearIncoming();
        if (transcriptScopeRef.current !== null && transcriptScopeRef.current !== transcriptScope(next)) clearTranscript();
        statusSnapshot.current = next;
        setStatus(next);
      }
      freshRef.current = true;
      setFresh(true);
    } catch (err) {
      if (!current() || controller.signal.aborted) return;
      if (forbidden(err)) {
        invalidate();
      } else {
        // A transient error never leaves a usable stale QR, prompt or
        // candidate. The current card may remain to explain retrying.
        freshRef.current = false;
        statusSnapshot.current = null;
        setFresh(false);
        clearInputs();
        setStatus(currentStatus => currentStatus ? {
          phase:'unavailable',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,chat_allowed:false,verified_username:null,
        } : null);
        setError(true);
      }
    } finally {
      if (statusRequest.current === controller) statusRequest.current = null;
    }
  }, [clearIncoming, clearInputs, clearTranscript, invalidate]);
  useEffect(() => {
    void refresh();
    const lost = () => invalidate();
    const replaced = () => { invalidate(); void refresh(); };
    window.addEventListener(AUTH_EVENTS.unauthorized, lost);
    window.addEventListener(AUTH_EVENTS.reauth, lost);
    window.addEventListener(AUTH_EVENTS.accessLost, lost);
    window.addEventListener(AUTH_EVENTS.sessionEnded, lost);
    window.addEventListener(AUTH_EVENTS.credentialsChanged, replaced);
    window.addEventListener(AUTH_EVENTS.resumed, replaced);
    const storageChanged = (event: StorageEvent) => {
      if (event.key === 'zeroclaw_token' || event.key === null) replaced();
    };
    window.addEventListener('storage', storageChanged);
    const visibilityChanged = () => {
      if (document.visibilityState !== 'visible') clearTranscript();
    };
    document.addEventListener('visibilitychange', visibilityChanged);
    return () => {
      authorityGeneration.current++; refreshSequence.current++; statusRequest.current?.abort();
      freshRef.current = false; statusSnapshot.current = null;
      incomingScopeRef.current = null; incomingOfferRef.current = null;
      transcriptScopeRef.current = null;
      transcriptRequest.current?.abort();
      transcriptRequest.current = null;
      if (transcriptTimer.current !== null) window.clearTimeout(transcriptTimer.current);
      transcriptTimer.current = null;
      document.removeEventListener('visibilitychange', visibilityChanged);
      window.removeEventListener(AUTH_EVENTS.unauthorized, lost);
      window.removeEventListener(AUTH_EVENTS.reauth, lost);
      window.removeEventListener(AUTH_EVENTS.accessLost, lost);
      window.removeEventListener(AUTH_EVENTS.sessionEnded, lost);
      window.removeEventListener(AUTH_EVENTS.credentialsChanged, replaced);
      window.removeEventListener(AUTH_EVENTS.resumed, replaced);
      window.removeEventListener('storage', storageChanged);
    };
  }, [refresh, invalidate, clearTranscript]);
  const available = status !== null;
  useEffect(() => {
    if (!available) return;
    const timer = window.setInterval(() => { void refresh(); }, 1500);
    return () => window.clearInterval(timer);
  }, [available, refresh]);
  useEffect(() => {
    if (!available) return;
    let alive = true;
    const generation = authorityGeneration.current;
    void getAvailableAgents().then(list => {
      if (!alive || generation !== authorityGeneration.current) return;
      const enabled = list.filter(a => a.enabled).map(a => a.alias);
      setAgents(enabled);
      const onlyAgent = enabled.length === 1 ? enabled[0] : undefined;
      if (onlyAgent !== undefined) setAgent(onlyAgent);
    }).catch(() => {});
    return () => { alive = false; };
  }, [available, authVersion]);
  useEffect(() => { setPromptValue(''); }, [status?.setup_id, status?.prompt_id]);
  useEffect(() => { setAllowChat(false); }, [status?.setup_id, status?.candidate?.alias, status?.candidate?.agent,
    status?.candidate?.self_id, status?.candidate?.owner_id, status?.candidate?.owner_chat_id]);

  const action = async <T,>(work: () => Promise<T>, applied?: (value: T) => void, afterRefresh?: (value: T) => void) => {
    if (busyRef.current || !freshRef.current) return;
    const generation = authorityGeneration.current;
    let settled: { value: T } | undefined;
    busyRef.current = true; freshRef.current = false;
    refreshSequence.current++; statusRequest.current?.abort();
    setBusy(true); setFresh(false); setError(false);
    try {
      const result = await work();
      if (generation === authorityGeneration.current) {
        applied?.(result);
        if (afterRefresh) settled = {value: result};
      }
    } catch (err) {
      if (generation === authorityGeneration.current) {
        if (forbidden(err)) invalidate();
        else setError(true);
      }
    } finally {
      if (generation === authorityGeneration.current) {
        busyRef.current = false; setBusy(false);
        await refresh();
        if (settled && generation === authorityGeneration.current && freshRef.current) afterRefresh?.(settled.value);
      }
    }
  };
  if (!status) return null;

  const phase = fresh || busy ? status.phase : "unavailable";
  const canStart = fresh && (phase === 'idle' || phase === 'needs_setup');
  const active = fresh && (phase === 'connected' || phase === 'needs_consent');
  const candidate = fresh && validCandidate(status.candidate) ? status.candidate : null;
  // The backend reports availability only for a currently installed, granted
  // exact factory. A named GPT profile alone is an eligibility hint for an
  // explicit request; the server verifies the actual build and account.
  const voiceStatusKnown = typeof status.voice_allowed === 'boolean' &&
    typeof status.voice_available === 'boolean' && typeof status.voice_restart_required === 'boolean';
  const voiceAllowed = voiceStatusKnown && status.voice_allowed && status.voice_available && !status.voice_restart_required;
  const voicePending = voiceStatusKnown && status.voice_restart_required && !status.voice_allowed && !status.voice_available;
  const namedGpt = candidate !== null && namedGptProvider(candidate);
  const canRevokeVoice = voiceStatusKnown && (status.voice_allowed || status.voice_restart_required);
  const canAllowVoice = voiceStatusKnown && namedGpt && !status.voice_allowed && !status.voice_available && !status.voice_restart_required;
  const changeVoiceConsent = (allow: boolean) => {
    // A delayed click from an old owner, status poll or paired session must
    // not act on the new active scope. The gateway still checks authority.
    if (statusSnapshot.current !== status || !freshRef.current || busyRef.current ||
        (allow ? !canAllowVoice : !canRevokeVoice)) return;
    clearIncoming(); clearTranscript();
    void action(() => post('/voice-consent', { allow_voice: allow }));
  };
  const currentTranscriptScope = active ? transcriptScope(status) : null;
  const captureStatus = currentTranscriptScope ? status.transcript : null;
  const visibleTranscript = transcriptDisplay?.scope === currentTranscriptScope ? transcriptDisplay : null;
  const localSummaryPending = transcriptRequest.current !== null && visibleTranscript?.last?.summary_attempt?.in_flight === true;
  const canUseTranscript = () => !!currentTranscriptScope && statusSnapshot.current === status && freshRef.current && !busyRef.current;
  const changeTranscriptConsent = (allow: boolean) => {
    if (!canUseTranscript() || !captureStatus || captureStatus.enabled === allow ||
        (allow && transcriptRequest.current !== null)) return;
    clearTranscript();
    void action(() => post('/transcript-consent', {allow_transcript: allow}));
  };
  const readTranscript = () => {
    if (!canUseTranscript() || !currentTranscriptScope || !captureStatus?.last_call_id ||
        transcriptRequest.current !== null) return;
    const scope = currentTranscriptScope;
    clearTranscript();
    transcriptScopeRef.current = scope;
    const controller = new AbortController();
    transcriptRequest.current = controller;
    // Subtract both network and refresh time from the server's remaining
    // whole seconds. Never extend the original call retention in this view.
    const started = performance.now();
    void action(async () => parseTranscript(await apiFetch<unknown>(root + '/transcript', {
      cache: 'no-store', signal: controller.signal,
    })), undefined, result => {
      if (transcriptRequest.current !== controller || controller.signal.aborted ||
          transcriptScopeRef.current !== scope || transcriptScope(statusSnapshot.current) !== scope) return;
      transcriptRequest.current = null;
      if (result.last?.call_id !== captureStatus.last_call_id) return;
      const expiresAt = started + result.expires_in_secs * 1000;
      const remaining = expiresAt - performance.now();
      const last = remaining > 0 ? result.last : null;
      setTranscriptDisplay({scope, last, expiresAt, summaryRoute: result.summary_route});
      if (last) transcriptTimer.current = window.setTimeout(clearTranscript, remaining);
    });
  };
  const summarizeTranscript = () => {
    if (!canUseTranscript() || !currentTranscriptScope || transcriptScopeRef.current !== currentTranscriptScope ||
        transcriptRequest.current !== null || !visibleTranscript?.last || !visibleTranscript.summaryRoute || visibleTranscript.last.summary_attempt !== null ||
        visibleTranscript.expiresAt === undefined || visibleTranscript.expiresAt <= performance.now()) return;
    const scope = currentTranscriptScope;
    const {last, summaryRoute, expiresAt} = visibleTranscript;
    const controller = new AbortController();
    transcriptRequest.current = controller;
    // The exact shown snapshot and route are the sole authorized attempt.
    // On an uncertain failure, do not present an automatic or one-click retry.
    const current = () => transcriptRequest.current === controller && !controller.signal.aborted &&
      transcriptScopeRef.current === scope && transcriptScope(statusSnapshot.current) === scope &&
      expiresAt > performance.now();
    const attempt = {provider_ref: summaryRoute.provider_ref, model: summaryRoute.model, result: null, in_flight: true};
    setTranscriptDisplay({...visibleTranscript, last: {...last, summary_attempt: attempt}});
    const started = performance.now();
    // Keep status polling and capture/Voice controls active while the summary request runs.
    void (async () => {
      try {
        const result = parseTranscript(await apiFetch<unknown>(root + '/transcript-summary', {
          method: 'POST', cache: 'no-store', signal: controller.signal,
          body: JSON.stringify({call_id: last.call_id, ...summaryRoute}),
        }));
        if (!current()) return;
        const returned = result.last?.summary_attempt;
        if (result.last?.call_id !== last.call_id || !returned ||
            returned.provider_ref !== attempt.provider_ref || returned.model !== attempt.model ||
            returned.in_flight || returned.result === null) throw new Error('invalid summary response');
        await refresh(true);
        if (!current() || !freshRef.current || busyRef.current) return;
        const nextExpiry = Math.min(expiresAt, started + result.expires_in_secs * 1000);
        const remaining = nextExpiry - performance.now();
        if (remaining <= 0) { clearTranscript(); return; }
        if (transcriptTimer.current !== null) window.clearTimeout(transcriptTimer.current);
        setTranscriptDisplay({scope, last: result.last, expiresAt: nextExpiry, summaryRoute: result.summary_route});
        transcriptTimer.current = window.setTimeout(clearTranscript, remaining);
      } catch (error) {
        if (!current()) return;
        if (forbidden(error)) { invalidate(); return; }
        setTranscriptDisplay({...visibleTranscript, last: {...last, summary_attempt: {...attempt, in_flight: false}}});
        await refresh(true);
      } finally {
        if (transcriptRequest.current === controller) transcriptRequest.current = null;
      }
    })();
  };
  const incomingScope = active ? incomingVoiceScope(status) : null;
  const reviewedOffer = incomingOffer && incomingOffer.scope === incomingScope ? incomingOffer : null;
  const reviewIncoming = () => {
    if (!incomingScope || statusSnapshot.current !== status || !freshRef.current || busyRef.current) return;
    // Explicit review retires the previous presentation, never polls offers.
    clearIncoming();
    incomingScopeRef.current = incomingScope;
    void action(() => post<{offer_id: string | null}>('/incoming-review', undefined), result => {
      if (incomingScopeRef.current !== incomingScope) return;
      if (result?.offer_id === null) {
        setIncomingNotice('none');
      } else if (typeof result?.offer_id === 'string' && result.offer_id.length > 0 && result.offer_id.length <= 128) {
        const reviewed = {offerId: result.offer_id, scope: incomingScope};
        incomingOfferRef.current = reviewed;
        setIncomingOffer(reviewed);
      } else {
        throw new Error('invalid incoming offer response');
      }
    });
  };
  const decideIncoming = (offer: ReviewedIncomingOffer, accept: boolean) => {
    if (!incomingScope || offer.scope !== incomingScope || incomingOfferRef.current !== offer ||
        statusSnapshot.current !== status || !freshRef.current || busyRef.current) return;
    // Consume the local presentation before any network await, including
    // unknown/rejected decisions. Never reuse or automatically retry a nonce.
    incomingOfferRef.current = null;
    setIncomingOffer(null);
    setIncomingNotice(null);
    void action(() => post('/incoming-decision', { offer_id: offer.offerId, accept }), () => {
      if (incomingScopeRef.current === incomingScope) setIncomingNotice(accept ? 'accepted' : 'declined');
    });
  };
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
          const selected = { alias, agent };
          void action(() => post<Preview>('/preview', selected), result => {
            if (result.alias !== selected.alias || result.agent !== selected.agent ||
                !/^[a-f0-9]{64}$/.test(result.native_digest)) throw new Error('invalid setup preview');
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
          if (!freshRef.current || busyRef.current || !trust) return;
          const id = Number(apiId);
          if (!Number.isSafeInteger(id) || id < 1 || id > 2147483647 ||
              !/^@?[A-Za-z0-9_]{1,64}$/.test(username) ||
              (!preview.saved_credentials && !((preview.resumable && !apiHash) || /^[a-fA-F0-9]{32}$/.test(apiHash))) ||
              (preview.existing && !preview.saved_credentials && !dbKey)) {
            setError(true); return;
          }
          const payload = {
            alias: preview.alias, agent: preview.agent, owner_username: username, api_id: id,
            api_hash: preview.saved_credentials ? '' : apiHash,
            existing_database_key: preview.existing && !preview.saved_credentials ? dbKey : null,
            trusted_library_digest: preview.native_digest, login_method: loginMethod,
          };
          setApiHash(''); setDbKey(''); setTrust(false);
          void action(() => post('/begin', payload), () => { setPreview(null); setUsername(''); });
        }}>
          <p className="text-sm">{preview.saved_credentials ? t('telegram_account.repair') : preview.existing ? t('telegram_account.migrate') : preview.resumable ? t('telegram_account.resume') : t('telegram_account.new')}</p>
          <label className="block text-sm">{t('telegram_account.owner_username')}<input className={inputClass} value={username} onChange={e => setUsername(e.target.value)} required maxLength={65} pattern="@?[A-Za-z0-9_]+" autoComplete="off" /></label>
          <label className="block text-sm">{t('telegram_account.api_id')}<input className={inputClass} type="number" min="1" max="2147483647" step="1" value={apiId} onChange={e => setApiId(e.target.value)} required readOnly={preview.existing} /></label>
          {!preview.saved_credentials && <label className="block text-sm">{t('telegram_account.api_hash')}<input className={inputClass} type="password" value={apiHash} onChange={e => setApiHash(e.target.value)} required={!preview.resumable} minLength={apiHash ? 32 : undefined} maxLength={32} pattern="[A-Fa-f0-9]{32}" autoComplete="off" /></label>}
          {preview.existing && !preview.saved_credentials && <label className="block text-sm">{t('telegram_account.database_key')}<input className={inputClass} type="password" value={dbKey} onChange={e => setDbKey(e.target.value)} required maxLength={256} autoComplete="off" /></label>}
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
          <div className="flex gap-2"><Button type="submit" disabled={busy || !trust}>{t('telegram_account.connect')}</Button><Button variant="ghost" disabled={busy} onClick={() => { setPreview(null); setApiHash(''); setDbKey(''); setTrust(false); }}>{t('common.back')}</Button></div>
        </form>
      )}
      {fresh && phase === 'qr' && status.qr_matrix && (
        <div className="space-y-2">
          <p className="text-sm">{t('telegram_account.qr_scan')}</p>
          <LoginQr rows={status.qr_matrix} />
        </div>
      )}
      {fresh && phase === 'login' && status.setup_id && status.prompt && status.prompt_id && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          if (!freshRef.current || busyRef.current || !promptValue) return;
          const value = promptValue;
          setPromptValue('');
          void action(() => post('/answer', { setup_id: status.setup_id, prompt_id: status.prompt_id, value }));
        }}>
          <label className="block text-sm">{t('telegram_account.prompt.' + status.prompt)}<input className={inputClass} type="password" autoComplete="off" value={promptValue} onChange={e => setPromptValue(e.target.value)} required maxLength={256} /></label>
          <Button type="submit" disabled={busy || !promptValue}>{t('telegram_account.continue')}</Button>
        </form>
      )}
      {phase === 'confirm_owner' && candidate && status.setup_id && (
        <div className="space-y-3">
          <div className="text-sm rounded border border-pc-border p-3">
            <p>{t('telegram_account.alias')}: {candidate.alias}</p>
            <p>{t('telegram_account.self_id')}: {candidate.self_id}</p>
            <p>{t('telegram_account.owner_username')}: {status.verified_username}</p>
            <p>{t('telegram_account.owner_id')}: {candidate.owner_id}</p>
            <p>{t('telegram_account.chat_id')}: {candidate.owner_chat_id}</p>
            <p>{t('telegram_account.agent')}: {candidate.agent}</p>
          </div>
          <label className="flex gap-2 text-sm"><input type="checkbox" checked={allowChat} onChange={e => setAllowChat(e.target.checked)} />{t('telegram_account.remember_chat')}</label>
          <Button disabled={busy} onClick={() => void action(() => post('/confirm', { setup_id: status.setup_id, allow_chat: allowChat }))}>{t('telegram_account.finish')}</Button>
        </div>
      )}
      {fresh && status.setup_id && ['connecting', 'login', 'qr', 'confirm_owner'].includes(phase) && (
        <Button variant="ghost" disabled={busy} onClick={() => {
          setPromptValue(''); setAllowChat(false);
          void action(() => post('/cancel', { setup_id: status.setup_id }));
        }}>{t('common.cancel')}</Button>
      )}
      {active && candidate && (
        <div className="space-y-2">
          <p className="text-sm">{t('telegram_account.alias')}: {candidate.alias} · {t('telegram_account.owner_id')}: {candidate.owner_id} · {t('telegram_account.agent')}: {candidate.agent}</p>
          <label className="flex gap-2 text-sm"><input type="checkbox" checked={status.chat_allowed} disabled={busy} onChange={e => { const value = e.target.checked; void action(() => post('/consent', { allow_chat: value })); }} />{t('telegram_account.remember_chat')}</label>
          {voiceStatusKnown ? <div className="space-y-2 border-t border-pc-border pt-3 text-sm">
            <p className="font-medium">{t('telegram_account.voice.title')}</p>
            {namedGpt && <p className="text-xs text-pc-text-muted">{t('telegram_account.voice.profile')}: {candidate.voice_provider}</p>}
            <p aria-live="polite">{t(voiceAllowed ? 'telegram_account.voice.allowed' :
              voicePending ? 'telegram_account.voice.restart_required' :
              canAllowVoice ? 'telegram_account.voice.not_allowed' : 'telegram_account.voice.unavailable')}</p>
            {canAllowVoice && <p className="text-xs text-pc-text-muted">{t('telegram_account.voice.request_help')}</p>}
            {canAllowVoice && <Button disabled={busy} onClick={() => changeVoiceConsent(true)}>{t('telegram_account.voice.allow')}</Button>}
            {canRevokeVoice && <Button variant="ghost" disabled={busy} onClick={() => changeVoiceConsent(false)}>{t('telegram_account.voice.revoke')}</Button>}
            {incomingScope && <div className="space-y-2">
              <Button variant="ghost" disabled={busy} onClick={reviewIncoming}>{t('telegram_account.incoming.review')}</Button>
              {incomingNotice && <p aria-live="polite">{t('telegram_account.incoming.' + incomingNotice)}</p>}
              {reviewedOffer && <div className="space-y-2">
                <p>{t('telegram_account.incoming.waiting')}</p>
                <div className="flex flex-wrap gap-2">
                  <Button disabled={busy} onClick={() => decideIncoming(reviewedOffer, true)}>{t('telegram_account.incoming.accept')}</Button>
                  <Button variant="ghost" disabled={busy} onClick={() => decideIncoming(reviewedOffer, false)}>{t('telegram_account.incoming.decline')}</Button>
                </div>
                <p className="text-xs text-pc-text-muted">{t('telegram_account.incoming.decline_help')}</p>
              </div>}
            </div>}
            {captureStatus && <div className="space-y-2 border-t border-pc-border pt-3">
              <p className="font-medium">{t('telegram_account.transcript.title')}</p>
              <p className="text-xs text-pc-text-muted">{t('telegram_account.transcript.help')}</p>
              <p aria-live="polite">{t(captureStatus.enabled ? 'telegram_account.transcript.enabled' : 'telegram_account.transcript.disabled')}</p>
              <div className="flex flex-wrap gap-2">
                <Button variant={captureStatus.enabled ? 'ghost' : 'primary'} disabled={busy}
                  aria-label={t(captureStatus.enabled ? 'telegram_account.transcript.clear' : 'telegram_account.transcript.enable')}
                  onClick={() => changeTranscriptConsent(!captureStatus.enabled)}>
                  {t(captureStatus.enabled ? 'entity_toggle.disable' : 'entity_toggle.enable')}
                </Button>
                {captureStatus.last_call_id && <Button variant="ghost" disabled={busy || localSummaryPending} onClick={readTranscript}>{t('telegram_account.transcript.view')}</Button>}
              </div>
              {visibleTranscript?.last === null && <p>{t('telegram_account.transcript.none')}</p>}
              {visibleTranscript?.last && <div className="space-y-2">
                <p className="text-xs text-pc-text-muted">{t('telegram_account.transcript.coverage')}</p>
                {visibleTranscript.last.gap && <p className="text-xs text-pc-text-muted">{t('telegram_account.transcript.gap')}</p>}
                {visibleTranscript.last.interrupted && <p className="text-xs text-pc-text-muted">{t('telegram_account.transcript.interrupted')}</p>}
                {visibleTranscript.last.missing_caller && <p className="text-xs text-pc-text-muted">{t('telegram_account.transcript.missing_caller')}</p>}
                {visibleTranscript.last.missing_assistant && <p className="text-xs text-pc-text-muted">{t('telegram_account.transcript.missing_assistant')}</p>}
                <ol className="space-y-2 max-h-96 overflow-auto">
                  {visibleTranscript.last.turns.map(turn => <li key={turn.sequence} className="rounded-md border border-pc-border p-2">
                    <p className="text-xs font-medium">{t(turn.role === 'caller' ? 'telegram_account.transcript.caller' : 'telegram_account.transcript.assistant')}{!turn.finalized && <> · {t('telegram_account.transcript.partial')}</>}</p>
                    <p className="whitespace-pre-wrap break-words">{turn.text}</p>
                  </li>)}
                </ol>
                {visibleTranscript.last.summary_attempt ? <div className="space-y-2 border-t border-pc-border pt-2">
                  <p className="font-medium">{t('telegram_account.transcript.summary.title')}</p>
                  <p className="text-xs text-pc-text-muted">{visibleTranscript.last.summary_attempt.provider_ref} · {visibleTranscript.last.summary_attempt.model}</p>
                  {visibleTranscript.last.summary_attempt.result !== null
                    ? <p className="whitespace-pre-wrap break-words">{visibleTranscript.last.summary_attempt.result}</p>
                    : <p aria-live="polite">{t(visibleTranscript.last.summary_attempt.in_flight
                      ? 'telegram_account.transcript.summary.pending' : 'telegram_account.transcript.summary.attempted')}</p>}
                </div> : visibleTranscript.summaryRoute && <div className="space-y-2 border-t border-pc-border pt-2">
                  <p>{visibleTranscript.summaryRoute.provider_ref} · {visibleTranscript.summaryRoute.model}</p>
                  <p className="text-xs text-pc-text-muted">{t('telegram_account.transcript.summary.help')}</p>
                  <Button variant="ghost" disabled={busy} onClick={summarizeTranscript}>{t('telegram_account.transcript.summary.generate')}</Button>
                </div>}
              </div>}
            </div>}
          </div> : <p className="text-xs text-pc-text-muted">{t('telegram_account.voice_later')}</p>}
        </div>
      )}
    </Card>
  );
}

/** The native owner supplies only the QR module matrix. No external image or
 * URL is created; this SVG includes the standard four-module quiet zone. */
function LoginQr({ rows }: { rows: string[] }) {
  if (!Array.isArray(rows)) return null;
  const width = rows.length;
  if (width < 21 || width > 177 || (width - 21) % 4 !== 0 ||
      rows.some(row => typeof row !== 'string' || row.length !== width || /[^01]/.test(row))) return null;
  const path = rows.flatMap((row, y) => Array.from(row, (bit, x) => bit === '1' ? `M${x + 4} ${y + 4}h1v1h-1z` : '')).join('');
  const size = width + 8;
  return <svg role="img" aria-label={t('telegram_account.login_qr')} className="w-64 max-w-full h-auto" viewBox={`0 0 ${size} ${size}`} shapeRendering="crispEdges">
    <rect width={size} height={size} fill="white" /><path d={path} fill="black" />
  </svg>;
}
