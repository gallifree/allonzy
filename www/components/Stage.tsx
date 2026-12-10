import { AnimatePresence, animate, motion, useMotionValue, useMotionValueEvent, useReducedMotion, useTransform } from 'motion/react'
import { type PointerEvent, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

// Screens sit edge to edge, sizes are fractions of the stage.
const SCREENS = [
  { os: 'macOS', width: 0.29, height: 0.74, text: 'al' },
  { os: 'Linux', width: 0.4, height: 1, text: 'lon' },
  { os: 'Windows', width: 0.31, height: 0.86, text: 'zy' },
]
const LEFT = SCREENS.map((_, i) => SCREENS.slice(0, i).reduce((sum, s) => sum + s.width, 0))
const CENTER = SCREENS.map((s, i) => LEFT[i] + s.width / 2)
const MAX_CHARS = 4

const screenAt = (x: number) => Math.max(0, LEFT.findLastIndex((left) => x >= left))
const percent = (v: number) => `${v * 100}%`

/** Three screens sharing the visitor's own pointer and keyboard. */
export default function Stage() {
  const { t } = useTranslation()
  const reduced = useReducedMotion()
  const x = useMotionValue(CENTER[0])
  const y = useMotionValue(0.72)
  const left = useTransform(x, percent)
  const top = useTransform(y, percent)
  const intro = useRef<{ stop(): void }>(null)
  const [active, setActive] = useState(0)
  const [texts, setTexts] = useState(SCREENS.map((s) => s.text))
  const [hovered, setHovered] = useState(false)
  const [focused, setFocused] = useState(false)
  const engaged = hovered || focused

  useMotionValueEvent(x, 'change', (v) => setActive(screenAt(v)))

  // One pass over the screens, then rest on the middle one.
  useEffect(() => {
    if (reduced) return
    intro.current = animate(x, [CENTER[0], CENTER[2], CENTER[1]], { delay: 0.6, duration: 4, ease: 'easeInOut' })
    return () => intro.current?.stop()
  }, [x, reduced])

  useEffect(() => {
    if (!engaged) return
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return
      const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key]
      if (step) {
        intro.current?.stop()
        const next = CENTER[Math.min(Math.max(active + step, 0), CENTER.length - 1)]
        intro.current = animate(x, next, { duration: reduced ? 0 : 0.35 })
      } else if (e.key === 'Backspace') {
        setTexts((ts) => ts.map((s, i) => (i === active ? Array.from(s).slice(0, -1).join('') : s)))
      } else if (Array.from(e.key).length === 1) {
        setTexts((ts) =>
          ts.map((s, i) => {
            if (i !== active) return s
            const kept = s === SCREENS[i].text ? '' : s
            return Array.from(kept + e.key).slice(-MAX_CHARS).join('')
          }),
        )
      } else return
      e.preventDefault()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [engaged, active, x, reduced])

  const follow = (e: PointerEvent<HTMLDivElement>) => {
    intro.current?.stop()
    const r = e.currentTarget.getBoundingClientRect()
    const px = Math.min(Math.max((e.clientX - r.left) / r.width, 0), 1)
    const ceiling = 1 - SCREENS[screenAt(px)].height
    x.set(px)
    y.set(Math.min(Math.max((e.clientY - r.top) / r.height, ceiling), 1))
  }

  return (
    <figure className="stage-figure">
      <div
        className="stage"
        role="group"
        tabIndex={0}
        aria-label={t('hero.hint')}
        onPointerEnter={() => setHovered(true)}
        onPointerLeave={() => setHovered(false)}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onPointerDown={follow}
        onPointerMove={follow}
      >
        {SCREENS.map((s, i) => (
          <div
            key={s.os}
            className={`screen screen-${i}`}
            data-lit={i === active}
            style={{ width: percent(s.width), height: percent(s.height) }}
            aria-hidden
          >
            <span className="screen-os">{s.os}</span>
            <span className="screen-text">
              <AnimatePresence initial={false} mode="popLayout">
                {Array.from(texts[i]).map((char, j) => (
                  <motion.span key={`${j}${char}`} initial={{ y: '40%', opacity: 0 }} animate={{ y: 0, opacity: 1 }}>
                    {char === ' ' ? ' ' : char}
                  </motion.span>
                ))}
              </AnimatePresence>
            </span>
          </div>
        ))}
        <motion.svg className="cursor" viewBox="0 0 24 24" style={{ left, top }} aria-hidden>
          <path d="M2 2 L2 20 L7 15.5 L10.5 22.5 L14 20.8 L10.6 14 L17 13.4 Z" />
        </motion.svg>
      </div>
      <figcaption>{t('hero.hint')}</figcaption>
    </figure>
  )
}
