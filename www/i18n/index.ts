import { createInstance } from 'i18next'
import { initReactI18next } from 'react-i18next'
import cn from './cn.json'
import de from './de.json'
import en from './en.json'
import es from './es.json'
import fr from './fr.json'
import pt from './pt.json'
import ru from './ru.json'

// typed so that a key missing from any language fails `tsc`
type Entry = { tag: string; label: string; translation: typeof en }

export const LANGS = {
  en: { tag: 'en', label: 'English', translation: en },
  fr: { tag: 'fr', label: 'Français', translation: fr },
  de: { tag: 'de', label: 'Deutsch', translation: de },
  pt: { tag: 'pt', label: 'Português', translation: pt },
  es: { tag: 'es', label: 'Español', translation: es },
  ru: { tag: 'ru', label: 'Русский', translation: ru },
  cn: { tag: 'zh-CN', label: '简体中文', translation: cn },
} satisfies Record<string, Entry>

export type Lang = keyof typeof LANGS
export const LANG_CODES = Object.keys(LANGS) as Lang[]

export const isLang = (s: string): s is Lang => s in LANGS

export const getLang = (pageContext: { routeParams?: Record<string, string> }): Lang => {
  const lang = pageContext.routeParams?.lang ?? ''
  return isLang(lang) ? lang : 'en'
}

/** GitHub Pages redirects `/fr` to `/fr/`, hence the trailing slash. */
export const langPath = (lang: Lang) => (lang === 'en' ? '/' : `/${lang}/`)

export const langHref = (lang: Lang) =>
  import.meta.env.BASE_URL.replace(/\/$/, '') + (lang === 'en' ? '/' : `/${lang}`)

export function createI18n(lng: Lang) {
  const i18n = createInstance()
  i18n.use(initReactI18next).init({
    lng,
    resources: LANGS,
    initAsync: false, // resources are bundled, so the first (server) render is translated
    interpolation: { escapeValue: false },
  })
  return i18n
}
