import { usePageContext } from 'vike-react/usePageContext'
import { getLang, LANG_CODES, LANGS, langPath } from '../../i18n'

const SITE = import.meta.env.VITE_SITE_URL

export default function Head() {
  const lang = getLang(usePageContext())
  if (!SITE) return null
  const url = (l: typeof lang) => SITE.replace(/\/$/, '') + langPath(l)
  return (
    <>
      <link rel="canonical" href={url(lang)} />
      {LANG_CODES.map((l) => (
        <link key={l} rel="alternate" hrefLang={LANGS[l].tag} href={url(l)} />
      ))}
      <link rel="alternate" hrefLang="x-default" href={url('en')} />
    </>
  )
}
