import { optionalTranslation, type TranslationKey } from './i18n';
import type { ValidationWarning } from './api';

const WARNING_KEYS: Partial<Record<string, TranslationKey>> = {
  security_audit_disabled_drops_certificate_record: 'validation_warning.security_audit_disabled_drops_certificate_record',
};

export function validationWarningMessage(warning: ValidationWarning): string {
  const key = WARNING_KEYS[warning.code];
  return (typeof key === 'string' ? optionalTranslation(key) : undefined) ?? warning.message;
}
