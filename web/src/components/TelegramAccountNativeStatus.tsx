import { useEffect, useState } from 'react';
import { apiFetch, ApiError, HttpError, OperatorRequiredError, UnauthorizedError } from '@/lib/api';
import { AUTH_EVENTS } from '@/lib/auth';
import { Badge, Button, Card } from '@/components/ui';
import { t } from '@/lib/i18n';

interface NativeStatus {
  path: string;
  sha256: string | null;
  trusted: boolean;
  missing: boolean;
}

type LoadState =
  | { alias: string; phase: 'checking' | 'failed' | 'denied' }
  | { alias: string; phase: 'ready'; result: NativeStatus };

function validStatus(result: NativeStatus): result is NativeStatus {
  return !!result && typeof result.path === 'string' && result.path.length > 0 &&
    (result.sha256 === null || (typeof result.sha256 === 'string' && /^[a-f0-9]{64}$/.test(result.sha256))) &&
    typeof result.trusted === 'boolean' && typeof result.missing === 'boolean' &&
    (!result.trusted || (!result.missing && result.sha256 !== null)) &&
    (!result.missing || result.sha256 === null);
}

function DiagnosticField({ label, value }: { label: string; value: string }) {
  return (
    <div className="space-y-1.5">
      <dt className="text-sm font-medium text-pc-text">{label}</dt>
      <dd className="rounded-[var(--radius-md)] border border-pc-border bg-pc-input px-3 py-2 text-sm font-mono break-all select-text text-pc-text">
        {value}
      </dd>
    </div>
  );
}

/** Native installation information is not an account login or a credential. */
export function TelegramAccountNativeStatus({ channelAlias }: { channelAlias: string }) {
  const [state, setState] = useState<LoadState>({ alias: channelAlias, phase: 'checking' });
  const [retry, setRetry] = useState(0);

  useEffect(() => {
    let request: AbortController | null = null;
    const cancel = () => {
      request?.abort();
      request = null;
    };
    const load = async () => {
      cancel();
      const controller = new AbortController();
      request = controller;
      setState({ alias: channelAlias, phase: 'checking' });
      const current = () => request === controller && !controller.signal.aborted;
      try {
        const result = await apiFetch<NativeStatus>('/api/telegram-account/onboarding/native/status', {
          method: 'POST', body: JSON.stringify({ alias: channelAlias }),
          signal: controller.signal, cache: 'no-store',
        });
        if (!current()) return;
        if (!validStatus(result)) throw new Error('invalid native diagnostic response');
        setState({ alias: channelAlias, phase: 'ready', result });
      } catch (error) {
        if (!current()) return;
        const denied = error instanceof UnauthorizedError || error instanceof OperatorRequiredError ||
          ((error instanceof ApiError || error instanceof HttpError) && [401, 403].includes(error.status));
        setState({ alias: channelAlias, phase: denied ? 'denied' : 'failed' });
      }
    };
    const lost = () => {
      cancel();
      setState({ alias: channelAlias, phase: 'denied' });
    };
    const changed = () => { void load(); };
    const storageChanged = (event: StorageEvent) => {
      if (event.key === 'zeroclaw_token' || event.key === null) changed();
    };
    const lossEvents = [AUTH_EVENTS.unauthorized, AUTH_EVENTS.reauth, AUTH_EVENTS.accessLost, AUTH_EVENTS.sessionEnded];
    const refreshEvents = [AUTH_EVENTS.credentialsChanged, AUTH_EVENTS.resumed];
    for (const event of lossEvents) window.addEventListener(event, lost);
    for (const event of refreshEvents) window.addEventListener(event, changed);
    window.addEventListener('storage', storageChanged);
    void load();
    return () => {
      cancel();
      for (const event of lossEvents) window.removeEventListener(event, lost);
      for (const event of refreshEvents) window.removeEventListener(event, changed);
      window.removeEventListener('storage', storageChanged);
    };
  }, [channelAlias, retry]);

  // Avoid even one render of another alias's previous diagnostic.
  const current: LoadState = state.alias === channelAlias ? state : { alias: channelAlias, phase: 'checking' };
  const checking = current.phase === 'checking';
  const result = current.phase === 'ready' ? current.result : null;
  const label = checking ? t('telegram_account.native.checking') : result?.trusted
    ? t('telegram_account.native.verified') : result?.missing
      ? t('telegram_account.native.missing') : t('telegram_account.native.unavailable');
  const tone = checking ? 'neutral' : result?.trusted ? 'ok' : result?.missing ? 'error' : 'warn';

  return (
    <Card className="max-w-3xl space-y-4" aria-busy={checking}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-sm font-medium text-pc-text">{t('telegram_account.native.trust')}</span>
        <span role="status"><Badge tone={tone}>{label}</Badge></span>
      </div>
      <dl className="space-y-3">
        <DiagnosticField label={t('telegram_account.native.path')} value={result?.path ?? '—'} />
        <DiagnosticField label={t('telegram_account.native.sha')} value={result?.sha256 ?? '—'} />
      </dl>
      {result && !result.trusted && (
        <p className="text-sm text-pc-text-muted">
          {t(result.missing ? 'telegram_account.native_library_missing' : 'telegram_account.native.admin_required')}
        </p>
      )}
      {(current.phase === 'failed' || current.phase === 'denied') && (
        <p role="alert" className="text-sm text-status-error">{t('telegram_account.native.error')}</p>
      )}
      {(current.phase === 'failed' || (result && !result.trusted)) && (
        <Button variant="ghost" onClick={() => setRetry(value => value + 1)}>{t('common.retry')}</Button>
      )}
    </Card>
  );
}
