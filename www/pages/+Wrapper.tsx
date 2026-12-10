import '@fontsource-variable/onest'
import '@fontsource-variable/unbounded'
import './style.css'
import { MotionConfig } from 'motion/react'
import { type ReactNode, useMemo } from 'react'
import { I18nextProvider } from 'react-i18next'
import { usePageContext } from 'vike-react/usePageContext'
import { createI18n, getLang } from '../i18n'

export default function Wrapper({ children }: { children: ReactNode }) {
  const lang = getLang(usePageContext())
  const i18n = useMemo(() => createI18n(lang), [lang])
  return (
    <I18nextProvider i18n={i18n}>
      <MotionConfig reducedMotion="user">{children}</MotionConfig>
    </I18nextProvider>
  )
}
