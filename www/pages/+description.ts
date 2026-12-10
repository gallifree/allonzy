import type { PageContext } from 'vike/types'
import { createI18n, getLang } from '../i18n'

export default (pageContext: PageContext) => createI18n(getLang(pageContext)).t('meta.description')
