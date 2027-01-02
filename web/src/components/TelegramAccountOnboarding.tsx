import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch, UnauthorizedError, OperatorRequiredError, HttpError, ApiError } from '@/lib/api';
import { AUTH_EVENTS } from '@/lib/auth';
import { Button, Card } from '@/components/ui';
import { t, type TranslationKey } from '@/lib/i18n';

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
  account_generation: string;
  voice_provider?: string | null;
}
interface Status {
  phase: keyof typeof PHASE_KEYS;
  alias: string | null;
  setup_id: string | null;
  prompt: 'phone' | 'code' | 'password' | null;
  prompt_id: string | null;
  qr_matrix: string[] | null;
  candidate: Candidate | null;
  chat_allowed: boolean;
  voice_allowed?: boolean;
  voice_available?: boolean;
  voice_eligible?: boolean;
  voice_confirmation?: string | null;
  voice_restart_required?: boolean;
  transcript?: { enabled: boolean; last_call_id: string | null } | null;
  summary?: { enabled: boolean; available: boolean; provider_ref: string; model: string; confirmation: string | null } | null;
  chat_consent_after_binding: boolean;
  verified_identity: string | null;
  proactive_text_allowed: boolean;
  authenticated_self_id?: number | null;
}
const PHASE_KEYS = {
  idle: 'telegram_account.phase.idle',
  needs_setup: 'telegram_account.phase.needs_setup',
  connecting: 'telegram_account.phase.connecting',
  login: 'telegram_account.phase.login',
  qr: 'telegram_account.phase.qr',
  confirm_owner: 'telegram_account.phase.confirm_owner',
  authenticated_unbound: 'telegram_account.phase.authenticated_unbound',
  discovering_owner: 'telegram_account.phase.discovering_owner',
  starting: 'telegram_account.phase.starting',
  verifying: 'telegram_account.phase.verifying',
  connected: 'telegram_account.phase.connected',
  needs_consent: 'telegram_account.phase.needs_consent',
  needs_reverification: 'telegram_account.phase.needs_reverification',
  restart_required: 'telegram_account.phase.restart_required',
  peer_unavailable: 'telegram_account.phase.peer_unavailable',
  unavailable: 'telegram_account.phase.unavailable',
} as const satisfies Record<string, TranslationKey>;
const PROMPT_KEYS = {
  phone: 'telegram_account.prompt.phone',
  code: 'telegram_account.prompt.code',
  password: 'telegram_account.prompt.password',
} as const satisfies Record<string, TranslationKey>;
const ERROR_KEYS = {
  failed: 'telegram_account.failed',
  native_library_missing: 'telegram_account.native_library_missing',
  owner_required: 'telegram_account.owner_required',
  native_trust_required: 'telegram_account.native_trust_required',
  pending_incompatible: 'telegram_account.pending_incompatible',
} as const satisfies Record<string, TranslationKey>;
const inputClass = 'w-full rounded-[var(--radius-md)] border border-pc-border bg-pc-base px-3 py-2 text-sm text-pc-fg';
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

function namedVoiceProvider(candidate: Candidate): boolean {
  return typeof candidate.voice_provider === 'string' && /^(gemini_live|gpt_live|grok_live|gpt_live_subscription|grok_live_subscription)\.[a-z0-9][a-z0-9_-]{0,62}$/.test(candidate.voice_provider);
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
  if (!status || !['connected', 'needs_consent'].includes(status.phase) ||
      !validCandidate(status.candidate) || !namedVoiceProvider(status.candidate) ||
      status.voice_allowed !== true || status.voice_available !== true ||
      status.voice_restart_required !== false) return null;
  const candidate = status.candidate;
  const generation = candidate.account_generation;
  const capture = status.transcript;
  if (typeof generation !== 'string' || !/^[1-9][0-9]{0,19}$/.test(generation) ||
      (generation.length === 20 && generation > '18446744073709551615') ||
      !capture || typeof capture.enabled !== 'boolean' ||
      (capture.last_call_id !== null && (!capture.enabled || typeof capture.last_call_id !== 'string' ||
        !capture.last_call_id || capture.last_call_id.length > 128))) return null;
  return JSON.stringify([candidate.alias, candidate.agent, generation, candidate.self_id,
    candidate.owner_id, candidate.owner_chat_id, candidate.voice_provider, capture.enabled, capture.last_call_id]);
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
type View = 'bind' | 'access' | 'credentials' | 'native';
interface Credentials { configured: boolean; api_id: number | null; authenticated_checkpoint: boolean; }
interface NativeStatus { path: string; sha256: string | null; trusted: boolean; }
export function TelegramAccountOnboarding({ channelAlias, onBound, view = 'bind' }: { channelAlias: string; onBound?: () => void; view?: View }) {
  const [status, setStatus] = useState<Status | null>(null);
  const [fresh, setFresh] = useState(false);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [credentials, setCredentials] = useState<Credentials | null>(null);
  const [nativeStatus, setNativeStatus] = useState<NativeStatus | null>(null);
  const prepared = useRef(false);
  const [identity, setIdentity] = useState('');
  const [apiId, setApiId] = useState('');
  const [apiHash, setApiHash] = useState('');
  const [loginMethod, setLoginMethod] = useState<'qr' | 'phone'>('qr');
  const [promptValue, setPromptValue] = useState('');
  const [allowChat, setAllowChat] = useState(false);
  const [allowProactive, setAllowProactive] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<keyof typeof ERROR_KEYS | null>(null);
  const refreshSequence = useRef(0);
  const authorityGeneration = useRef(0);
  const statusRequest = useRef<AbortController | null>(null);
  const busyRef = useRef(false);
  const freshRef = useRef(false);
  const statusSnapshot = useRef<Status | null>(null);
  const transcriptScopeRef = useRef<string | null>(null);
  const transcriptRequest = useRef<AbortController | null>(null);
  const transcriptTimer = useRef<number | null>(null);
  const [transcriptDisplay, setTranscriptDisplay] = useState<TranscriptDisplay | null>(null);


  const clearTranscript = useCallback(() => {
    transcriptScopeRef.current = null;
    transcriptRequest.current?.abort();
    transcriptRequest.current = null;
    if (transcriptTimer.current !== null) window.clearTimeout(transcriptTimer.current);
    transcriptTimer.current = null;
    setTranscriptDisplay(null);
  }, []);

  const clearInputs = useCallback(() => {
    setPreview(null); setCredentials(null); setNativeStatus(null); setApiId(''); setApiHash('');
    setPromptValue(''); setAllowChat(false); setAllowProactive(false); setIdentity(''); setLoginMethod('qr');
    clearTranscript();
  }, [clearTranscript]);
  const invalidate = useCallback(() => {
    authorityGeneration.current++;
    refreshSequence.current++;
    statusRequest.current?.abort();
    statusRequest.current = null;
    busyRef.current = false;
    freshRef.current = false;
    statusSnapshot.current = null;
    setBusy(false); setFresh(false); setStatus(null); setError(null);
    prepared.current = false; clearInputs();
  }, [clearInputs, channelAlias]);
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
      if (!next || !Object.prototype.hasOwnProperty.call(PHASE_KEYS, next.phase) ||
          (next.prompt !== null && !Object.prototype.hasOwnProperty.call(PROMPT_KEYS, next.prompt))) throw new Error('invalid setup status');
      const otherAlias = channelAlias && (next.alias !== null || next.setup_id || next.candidate) && next.alias !== channelAlias;
      if (next.phase === 'unavailable' || otherAlias) {
        statusSnapshot.current = null;
        clearInputs();
        setStatus({phase:'unavailable',alias:null,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,chat_allowed:false,proactive_text_allowed:false,chat_consent_after_binding:false,verified_identity:null});
      } else {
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
        prepared.current = false;
        clearInputs();
        setStatus(currentStatus => currentStatus ? {
          phase:'unavailable',alias:null,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,chat_allowed:false,proactive_text_allowed:false,chat_consent_after_binding:false,verified_identity:null,
        } : null);
        setError('failed');
      }
    } finally {
      if (statusRequest.current === controller) statusRequest.current = null;
    }
  }, [clearInputs, clearTranscript, invalidate, channelAlias]);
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
  useEffect(() => { setPromptValue(''); }, [status?.setup_id, status?.prompt_id]);
  useEffect(() => { setAllowChat(false); setAllowProactive(false); }, [status?.setup_id, status?.candidate?.alias, status?.candidate?.agent,
    status?.candidate?.self_id, status?.candidate?.owner_id, status?.candidate?.owner_chat_id]);

  const action = async <T,>(work: () => Promise<T>, applied?: (value: T) => void, afterRefresh?: (value: T) => void) => {
    if (busyRef.current || !freshRef.current) return;
    const generation = authorityGeneration.current;
    let settled: { value: T } | undefined;
    busyRef.current = true; freshRef.current = false;
    refreshSequence.current++; statusRequest.current?.abort();
    setBusy(true); setFresh(false); setError(null);
    try {
      const result = await work();
      if (generation === authorityGeneration.current) {
        applied?.(result);
        if (afterRefresh) settled = {value: result};
      }
    } catch (err) {
      if (generation === authorityGeneration.current) {
        if (forbidden(err)) invalidate();
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_native_library_missing') setError('native_library_missing');
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_native_trust_required') setError('native_trust_required');
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_pending_incompatible') setError('pending_incompatible');
        else if (err instanceof ApiError && err.status === 409 && err.envelope.code === 'telegram_account_owner_required') { clearInputs(); setError('owner_required'); }
        else setError('failed');
      }
    } finally {
      if (generation === authorityGeneration.current) {
        busyRef.current = false; setBusy(false);
        await refresh();
        if (settled && generation === authorityGeneration.current && freshRef.current) afterRefresh?.(settled.value);
      }
    }
  };
  const prepare = async () => {
    if (!channelAlias || view === 'access') return;
    prepared.current = true;
    await action(async () => {
      if (view === 'native') {
        const next = await post<NativeStatus>('/native/status', { alias: channelAlias });
        return { native: next };
      }
      const next = await post<Preview>('/preview', { alias: channelAlias });
      if (next.alias !== channelAlias || !next.agent || !/^[a-f0-9]{64}$/.test(next.native_digest)) throw new Error('invalid setup preview');
      const nextCredentials = await post<Credentials>('/credentials/status', { alias: channelAlias, agent: next.agent });
      return { preview: next, credentials: nextCredentials };
    }, result => {
      if ('native' in result && result.native) setNativeStatus(result.native);
      if ('preview' in result && result.preview && result.credentials) {
        setPreview(result.preview); setCredentials(result.credentials);
        setApiId(result.credentials.api_id?.toString() ?? '');
      }
    });
  };
  useEffect(() => {
    if (fresh && !busy && !prepared.current && channelAlias && view !== 'access') {
      if (view === 'native' || (view === 'credentials' && status?.phase !== 'unavailable') || ['idle', 'needs_setup'].includes(status?.phase ?? '')) void prepare();
    }
  }, [fresh, busy, status?.phase, channelAlias, view]); // one preflight per mounted view or explicit retry
  if (!status) return null;

  const phase = fresh || busy ? status.phase : "unavailable";
  const canStart = fresh && (phase === 'idle' || phase === 'needs_setup');
  const active = fresh && (phase === 'connected' || phase === 'needs_consent');
  const candidate = fresh && validCandidate(status.candidate) ? status.candidate : null;
  // The backend reports availability only for a currently installed, granted
  // exact factory. Only the server may present current eligible consent
  // for the selected provider and exact authorization revision.
  const voiceStatusKnown = typeof status.voice_allowed === 'boolean' &&
    typeof status.voice_available === 'boolean' && typeof status.voice_restart_required === 'boolean';
  const voiceAllowed = voiceStatusKnown && status.voice_allowed && status.voice_available && !status.voice_restart_required;
  const voicePending = voiceStatusKnown && status.voice_restart_required && !status.voice_allowed && !status.voice_available;
  const namedVoice = candidate !== null && namedVoiceProvider(candidate);
  const provider = namedVoice ? candidate?.voice_provider : null;
  const gptSubscription = provider?.startsWith('gpt_live_subscription.') === true;
  const grokSubscription = provider?.startsWith('grok_live_subscription.') === true;
  const canRevokeVoice = voiceStatusKnown && (status.voice_allowed || status.voice_restart_required);
  const canAllowVoice = voiceStatusKnown && namedVoice && status.voice_eligible === true &&
    typeof status.voice_confirmation === 'string' && status.voice_confirmation.length > 0 &&
    !status.voice_allowed && !status.voice_available && !status.voice_restart_required;
  const changeVoiceConsent = (allow: boolean) => {
    // A delayed click from an old owner, status poll or paired session must
    // not act on the new active scope. The gateway still checks authority.
    if (statusSnapshot.current !== status || !freshRef.current || busyRef.current ||
        (allow ? !canAllowVoice : !canRevokeVoice)) return;
    clearTranscript();
    void action(() => post('/voice-consent', allow ? {
      allow_voice: true, provider, voice_confirmation: status.voice_confirmation,
      confirm_provider: !gptSubscription,
    } : { allow_voice: false }));
  };
  const summary = active && status.chat_allowed && voiceAllowed ? status.summary : null;
  const changeSummaryConsent = (allow: boolean) => {
    if (!summary || !candidate || statusSnapshot.current !== status || !freshRef.current || busyRef.current ||
        summary.enabled === allow || (allow && !summary.confirmation)) return;
    void action(() => post('/summary-consent', {
      allow_summary: allow, account_generation: candidate.account_generation,
      confirmation: allow ? summary.confirmation : null,
    }));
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
  return (
    <Card className="p-5 space-y-4 max-w-3xl">
      <div>
        <h2 className="text-base font-semibold">{view === 'native' ? t('telegram_account.tab.native') : view === 'credentials' ? t('telegram_account.credentials.title') : view === 'access' ? t('telegram_account.access.title') : t('telegram_account.title')}</h2>
        {!active && (view === 'bind') && <p className="text-sm text-pc-fg-muted">{t('telegram_account.description')}</p>}
      </div>
      <p className={phase === 'confirm_owner' ? 'sr-only' : 'text-sm font-medium'} aria-live="polite">{t(PHASE_KEYS[phase])}</p>
      {error && <p role="alert" className="text-sm text-status-error">{t(ERROR_KEYS[error])}</p>}
      {view === 'native' && nativeStatus && <dl className="text-sm break-all">
        <dt>{t('telegram_account.native.path')}</dt><dd>{nativeStatus.path}</dd>
        <dt>{t('telegram_account.native.sha')}</dt><dd className="font-mono">{nativeStatus.sha256 ?? t('telegram_account.native.unavailable')}</dd>
        <dt>{t('telegram_account.native.trust')}</dt><dd>{nativeStatus.trusted ? t('telegram_account.native.verified') : t('telegram_account.native.admin_required')}</dd>
      </dl>}
      {view === 'credentials' && preview && credentials && (
        credentials.configured ? <p className="text-sm">{t('telegram_account.credentials.configured')} ({t('telegram_account.api_id')} {credentials.api_id})</p> :
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          const id = Number(apiId);
          if (!Number.isSafeInteger(id) || id < 1 || id > 2147483647 || !/^[a-fA-F0-9]{32}$/.test(apiHash)) return;
          const payload = { alias: preview.alias, agent: preview.agent, trusted_library_digest: preview.native_digest, api_id: id, api_hash: apiHash };
          setApiHash('');
          void action(() => post('/credentials', payload), () => setCredentials({configured:true,api_id:id,authenticated_checkpoint:false}));
        }}>
          <label className="block text-sm">{t('telegram_account.api_id')}<input className={inputClass} type="number" min="1" max="2147483647" value={apiId} onChange={e=>setApiId(e.target.value)} required /></label>
          <label className="block text-sm">{t('telegram_account.api_hash')}<input className={inputClass} type="password" maxLength={32} pattern="[A-Fa-f0-9]{32}" autoComplete="off" value={apiHash} onChange={e=>setApiHash(e.target.value)} required /></label>
          <p className="text-xs text-pc-fg-muted">{t('telegram_account.storage')}</p>
          <Button type="submit" disabled={busy}>{t('telegram_account.credentials.save')}</Button>
        </form>
      )}
      {view === 'bind' && canStart && credentials?.configured === false && <p className="text-sm">{t('telegram_account.credentials.first')}</p>}
      {view === 'bind' && canStart && preview && credentials?.configured && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          void action(() => post('/authenticate', { alias:preview.alias, agent:preview.agent, trusted_library_digest:preview.native_digest, login_method:loginMethod }));
        }}>
          <fieldset className="space-y-1 text-sm">
            <legend>{t('telegram_account.login_method')}</legend>
            <label className="flex gap-2"><input type="radio" name="telegram-login" checked={loginMethod === 'qr'} onChange={()=>setLoginMethod('qr')}/>{t('telegram_account.login_qr')}</label>
            <label className="flex gap-2"><input type="radio" name="telegram-login" checked={loginMethod === 'phone'} onChange={()=>setLoginMethod('phone')}/>{t('telegram_account.login_phone')}</label>
          </fieldset>
          <Button type="submit" disabled={busy}>{t('telegram_account.connect')}</Button>
        </form>
      )}
      {view === 'bind' && fresh && (status.authenticated_self_id || candidate) && <div className="text-sm">
        <p>{t('telegram_account.self_id')}: {status.authenticated_self_id ?? candidate?.self_id}</p>
        {!active && (view === 'bind') && <p>{t('telegram_account.access.configure')}</p>}
      </div>}
      {view === 'access' && fresh && phase === 'authenticated_unbound' && status.setup_id && (
        <form className="space-y-3" onSubmit={e=>{
          e.preventDefault();
          const owner = identity.trim();
          if (!/^@?[A-Za-z0-9_]{1,64}$/.test(owner)) return;
          void action(()=>post('/access',{setup_id:status.setup_id,owner_identity:owner}));
        }}>
          <label className="block text-sm">{t('telegram_account.owner_identity')}<input className={inputClass} value={identity} onChange={e=>setIdentity(e.target.value)} required maxLength={65} pattern="@?[A-Za-z0-9_]+" autoComplete="off"/></label>
          <Button type="submit" disabled={busy || !identity.trim()}>{t('telegram_account.continue')}</Button>
        </form>
      )}
      {view === 'access' && canStart && <p className="text-sm">{t('telegram_account.access.login_first')}</p>}
      {view !== 'access' && error && <Button variant="ghost" disabled={busy} onClick={()=>void prepare()}>{t('telegram_account.retry')}</Button>}
      {(view === 'bind') && fresh && phase === 'qr' && status.qr_matrix && (
        <div className="space-y-2">
          <p className="text-sm">{t('telegram_account.qr_scan')}</p>
          <LoginQr rows={status.qr_matrix} />
        </div>
      )}
      {(view === 'bind') && fresh && phase === 'login' && status.setup_id && status.prompt && status.prompt_id && (
        <form className="space-y-3" onSubmit={e => {
          e.preventDefault();
          if (!freshRef.current || busyRef.current || !promptValue) return;
          const value = promptValue;
          setPromptValue('');
          void action(() => post('/answer', { setup_id: status.setup_id, prompt_id: status.prompt_id, value }));
        }}>
          <label className="block text-sm">{t(PROMPT_KEYS[status.prompt])}<input className={inputClass} type="password" autoComplete="off" value={promptValue} onChange={e => setPromptValue(e.target.value)} required maxLength={256} /></label>
          <Button type="submit" disabled={busy || !promptValue}>{t('telegram_account.continue')}</Button>
        </form>
      )}
      {(view === 'access') && phase === 'confirm_owner' && candidate && status.setup_id && (
        <div className="space-y-3">
          <div className="text-sm rounded border border-pc-border p-3">
            <p>{t('telegram_account.alias')}: {candidate.alias}</p>
            <p>{t('telegram_account.self_id')}: {candidate.self_id}</p>
            <p>{t('telegram_account.owner_identity')}: {status.verified_identity}</p>
            <p>{t('telegram_account.owner_id')}: {candidate.owner_id}</p>
            <p>{t('telegram_account.chat_id')}: {candidate.owner_chat_id}</p>
            <p>{t('telegram_account.agent')}: {candidate.agent}</p>
          </div>
          {!status.chat_consent_after_binding && <>
            <label className="flex gap-2 text-sm"><input type="checkbox" checked={allowChat} onChange={e => { setAllowChat(e.target.checked); if (!e.target.checked) setAllowProactive(false); }} />{t('telegram_account.remember_chat')}</label>
            <label className="flex gap-2 text-sm"><input type="checkbox" checked={allowChat && allowProactive} disabled={!allowChat || busy} onChange={e => setAllowProactive(e.target.checked)} />{t('telegram_account.remember_proactive_text')}</label>
          </>}
          <Button disabled={busy} onClick={() => void action(() => post('/confirm', { setup_id: status.setup_id, allow_chat: !status.chat_consent_after_binding && allowChat, proactive_text_allowed: !status.chat_consent_after_binding && allowChat && allowProactive }), () => onBound?.())}>{t('telegram_account.finish')}</Button>
        </div>
      )}
      {fresh && status.setup_id && ['connecting', 'login', 'qr', 'authenticated_unbound', 'discovering_owner', 'confirm_owner'].includes(phase) && (view === 'bind' || view === 'access') && (
        <Button variant="ghost" disabled={busy} onClick={() => {
          setPromptValue(''); setAllowChat(false); setAllowProactive(false);
          void action(() => post('/cancel', { setup_id: status.setup_id }));
        }}>{t('common.cancel')}</Button>
      )}
      {(view === 'access') && active && candidate && (
        <div className="space-y-2">
          <details className="text-sm text-pc-fg-muted">
            <summary className="cursor-pointer">{t('telegram_account.identity_details')}</summary>
            <div className="mt-2 space-y-1">
              {!channelAlias && <p>{t('telegram_account.alias')}: {candidate.alias}</p>}
              <p>{t('telegram_account.owner_id')}: {candidate.owner_id}</p>
              <p>{t('telegram_account.agent')}: {candidate.agent}</p>
            </div>
          </details>
          <div className="space-y-2 border-t border-pc-border pt-3 text-sm">
            <p className="font-medium">{t('telegram_account.chat.title')}</p>
            <p aria-live="polite">{t(status.chat_allowed ? 'telegram_account.chat.enabled' : 'telegram_account.chat.disabled')}</p>
            {!status.chat_allowed && <p className="text-xs text-pc-fg-muted">{t('telegram_account.remember_chat')}</p>}
            <Button
              variant={status.chat_allowed ? 'ghost' : 'primary'}
              aria-label={t(status.chat_allowed ? 'telegram_account.chat.disable' : 'telegram_account.chat.enable')}
              disabled={busy}
              onClick={() => void action(() => post('/consent', { allow_chat: !status.chat_allowed, proactive_text_allowed: false }))}
            >{t(status.chat_allowed ? 'entity_toggle.disable' : 'entity_toggle.enable')}</Button>
            <label className="flex gap-2 text-sm"><input aria-label={t('telegram_account.proactive_text_aria')} type="checkbox" checked={status.chat_allowed && status.proactive_text_allowed === true} disabled={busy || !status.chat_allowed} onChange={e => { const value = e.target.checked; void action(() => post('/consent', { allow_chat: true, proactive_text_allowed: value })); }} />{t('telegram_account.remember_proactive_text')}</label>
          </div>
          {voiceStatusKnown ? <div className="space-y-2 border-t border-pc-border pt-3 text-sm">
            <p className="font-medium">{t('telegram_account.voice.title')}</p>
            {namedVoice && <p className="text-xs text-pc-fg-muted">{t('telegram_account.voice.profile')}: {candidate.voice_provider}</p>}
            <p aria-live="polite">{t(voiceAllowed ? 'telegram_account.voice.allowed' :
              voicePending ? 'telegram_account.voice.restart_required' :
              canAllowVoice ? 'telegram_account.voice.not_allowed' : 'telegram_account.voice.unavailable')}</p>
            {canAllowVoice && <p className="text-xs text-pc-fg-muted">{t(gptSubscription ? 'telegram_account.voice.request_help' : grokSubscription ? 'telegram_account.voice.grok_help' : 'telegram_account.voice.api_help')}</p>}
            {canAllowVoice && <Button disabled={busy} aria-label={t('telegram_account.voice.allow')} onClick={() => changeVoiceConsent(true)}>{t('entity_toggle.enable')}</Button>}
            {canRevokeVoice && <Button variant="ghost" disabled={busy} aria-label={t('telegram_account.voice.revoke')} onClick={() => changeVoiceConsent(false)}>{t('entity_toggle.disable')}</Button>}
            {status.chat_allowed && voiceAllowed && <div className="space-y-2 border-t border-pc-border pt-3">
              <p className="font-medium">{t('telegram_account.call_summary.title')}</p>
              {summary ? <>
                <p className="text-xs text-pc-fg-muted">{t('telegram_account.call_summary.provider')}: {summary.provider_ref} · {summary.model}</p>
                <p aria-live="polite">{t(summary.enabled ? 'telegram_account.call_summary.enabled' : 'telegram_account.call_summary.disabled')}</p>
                {!summary.available && <p className="text-xs text-pc-fg-muted">{t('telegram_account.call_summary.unavailable')}</p>}
                {!summary.enabled && summary.available && <p className="text-xs text-pc-fg-muted">{t('telegram_account.call_summary.help')}</p>}
                <Button variant={summary.enabled ? 'ghost' : 'primary'} disabled={busy || (!summary.enabled && (!summary.available || !summary.confirmation))}
                  aria-label={t(summary.enabled ? 'telegram_account.call_summary.disable' : 'telegram_account.call_summary.enable')}
                  onClick={() => changeSummaryConsent(!summary.enabled)}>
                  {t(summary.enabled ? 'entity_toggle.disable' : 'entity_toggle.enable')}
                </Button>
              </> : <p className="text-xs text-pc-fg-muted">{t('telegram_account.call_summary.unavailable')}</p>}
            </div>}
            {captureStatus && <div className="space-y-2 border-t border-pc-border pt-3">
              <p className="font-medium">{t('telegram_account.transcript.title')}</p>
              <p className="text-xs text-pc-fg-muted">{t('telegram_account.transcript.help')}</p>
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
                <p className="text-xs text-pc-fg-muted">{t('telegram_account.transcript.coverage')}</p>
                {visibleTranscript.last.gap && <p className="text-xs text-pc-fg-muted">{t('telegram_account.transcript.gap')}</p>}
                {visibleTranscript.last.interrupted && <p className="text-xs text-pc-fg-muted">{t('telegram_account.transcript.interrupted')}</p>}
                {visibleTranscript.last.missing_caller && <p className="text-xs text-pc-fg-muted">{t('telegram_account.transcript.missing_caller')}</p>}
                {visibleTranscript.last.missing_assistant && <p className="text-xs text-pc-fg-muted">{t('telegram_account.transcript.missing_assistant')}</p>}
                <ol className="space-y-2 max-h-96 overflow-auto">
                  {visibleTranscript.last.turns.map(turn => <li key={turn.sequence} className="rounded-md border border-pc-border p-2">
                    <p className="text-xs font-medium">{t(turn.role === 'caller' ? 'telegram_account.transcript.caller' : 'telegram_account.transcript.assistant')}{!turn.finalized && <> · {t('telegram_account.transcript.partial')}</>}</p>
                    <p className="whitespace-pre-wrap break-words">{turn.text}</p>
                  </li>)}
                </ol>
                {visibleTranscript.last.summary_attempt ? <div className="space-y-2 border-t border-pc-border pt-2">
                  <p className="font-medium">{t('telegram_account.transcript.summary.title')}</p>
                  <p className="text-xs text-pc-fg-muted">{visibleTranscript.last.summary_attempt.provider_ref} · {visibleTranscript.last.summary_attempt.model}</p>
                  {visibleTranscript.last.summary_attempt.result !== null
                    ? <p className="whitespace-pre-wrap break-words">{visibleTranscript.last.summary_attempt.result}</p>
                    : <p aria-live="polite">{t(visibleTranscript.last.summary_attempt.in_flight
                      ? 'telegram_account.transcript.summary.pending' : 'telegram_account.transcript.summary.attempted')}</p>}
                </div> : visibleTranscript.summaryRoute && <div className="space-y-2 border-t border-pc-border pt-2">
                  <p>{visibleTranscript.summaryRoute.provider_ref} · {visibleTranscript.summaryRoute.model}</p>
                  <p className="text-xs text-pc-fg-muted">{t('telegram_account.transcript.summary.help')}</p>
                  <Button variant="ghost" disabled={busy} onClick={summarizeTranscript}>{t('telegram_account.transcript.summary.generate')}</Button>
                </div>}
              </div>}
            </div>}
          </div> : <p className="text-xs text-pc-fg-muted">{t('telegram_account.voice_later')}</p>}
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
