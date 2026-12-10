import type { PageContext } from 'vike/types'
import { getLang, LANGS } from '../i18n'

export default (pageContext: PageContext) => LANGS[getLang(pageContext)].tag
