import { useTranslation } from 'react-i18next'
import en from '@/locales/en.json'
export function useOperabilityText() {
  const { t } = useTranslation()
  return (key: keyof typeof en.operability) =>
    t(`operability.${key}`, { defaultValue: en.operability[key] })
}
