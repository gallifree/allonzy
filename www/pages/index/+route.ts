import type { PageContext } from 'vike/types'
import { isLang } from '../../i18n'

export default ({ urlPathname }: PageContext) => {
  const [lang = '', ...rest] = urlPathname.split('/').filter(Boolean)
  if (lang === '') return { routeParams: { lang: 'en' } }
  if (rest.length === 0 && isLang(lang) && lang !== 'en') return { routeParams: { lang } }
  return false
}
