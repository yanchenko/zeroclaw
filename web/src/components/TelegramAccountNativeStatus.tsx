import { useEffect, useState } from 'react';
import { apiFetch, ApiError, HttpError, OperatorRequiredError, UnauthorizedError } from '@/lib/api';
import { AUTH_EVENTS } from '@/lib/auth';
import { Badge, Button, Card } from '@/components/ui';
import { t } from '@/lib/i18n';

const readiness = ['ready', 'missing', 'unreadable', 'hash_mismatch', 'untrusted'] as const;
type Readiness = typeof readiness[number];
interface NativeArtifact {
  status: Readiness;
  path: string | null;
}
interface NativeStatus {
  tdlib: NativeArtifact;
  tgcalls: NativeArtifact | null;
}

type LoadState =
  | { alias: string; phase: 'checking' | 'failed' | 'denied' }
  | { alias: string; phase: 'ready'; result: NativeStatus };

function validArtifact(artifact: NativeArtifact): boolean {
  return !!artifact && readiness.includes(artifact.status) &&
    (artifact.path === null || (typeof artifact.path === 'string' && artifact.path.length > 0));
}

function validStatus(result: NativeStatus): boolean {
  return !!result && validArtifact(result.tdlib) &&
    (result.tgcalls === null || validArtifact(result.tgcalls));
}

const labels = {
  ready: 'telegram_account.native.ready',
  missing: 'telegram_account.native.missing',
  unreadable: 'telegram_account.native.unreadable',
  hash_mismatch: 'telegram_account.native.hash_mismatch',
  untrusted: 'telegram_account.native.untrusted',
} as const;
const details = {
  missing: 'telegram_account.native.install_missing',
  unreadable: 'telegram_account.native.read_failed',
  hash_mismatch: 'telegram_account.native.replace_mismatched',
  untrusted: 'telegram_account.native.admin_required',
} as const;

function LibraryStatus({ name, artifact }: { name: string; artifact: NativeArtifact }) {
  const ready = artifact.status === 'ready';
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium text-pc-fg">{name}</span>
        <span role="status"><Badge tone={ready ? 'ok' : 'error'}>{t(labels[artifact.status])}</Badge></span>
      </div>
      {artifact.status !== 'ready' && (
        <>
          <p className="text-sm text-pc-fg-muted">{t(details[artifact.status])}</p>
          {artifact.path && (
            <p className="text-xs font-mono break-all select-text text-pc-fg-muted">{artifact.path}</p>
          )}
        </>
      )}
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

  return (
    <Card className="max-w-3xl space-y-4" aria-busy={checking}>
      {checking && <span role="status"><Badge tone="neutral">{t('telegram_account.native.checking')}</Badge></span>}
      {result && (
        <>
          <LibraryStatus name={t('telegram_account.native.tdlib')} artifact={result.tdlib} />
          {result.tgcalls && (
            <div className="border-t border-pc-border pt-4">
              <LibraryStatus name={t('telegram_account.native.tgcalls')} artifact={result.tgcalls} />
            </div>
          )}
        </>
      )}
      {(current.phase === 'failed' || current.phase === 'denied') && (
        <div className="space-y-2" role="alert">
          <Badge tone="warn">{t('telegram_account.native.unavailable')}</Badge>
          <p className="text-sm text-status-error">{t('telegram_account.native.error')}</p>
        </div>
      )}
      {(current.phase === 'failed' || (result && (result.tdlib.status !== 'ready' ||
        (result.tgcalls && result.tgcalls.status !== 'ready')))) && (
        <Button variant="ghost" onClick={() => setRetry(value => value + 1)}>{t('common.retry')}</Button>
      )}
    </Card>
  );
}
