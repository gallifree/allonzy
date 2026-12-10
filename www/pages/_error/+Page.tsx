import { useTranslation } from 'react-i18next'
import { langHref } from '../../i18n'

export default function ErrorPage() {
  const { t } = useTranslation()
  return (
    <main className="error">
      <h1>{t('error.title')}</h1>
      <a className="button" href={langHref('en')}>
        {t('error.home')}
      </a>
    </main>
  )
}
