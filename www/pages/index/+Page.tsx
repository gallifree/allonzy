import logo from '../../../resources/mu.gallifree.Allonzy.svg?no-inline'
import { Trans, useTranslation } from 'react-i18next'
import { usePageContext } from 'vike-react/usePageContext'
import Stage from '../../components/Stage'
import { getLang, LANG_CODES, LANGS, langHref } from '../../i18n'

// set by the Pages workflow
const REPO = `https://github.com/${import.meta.env.VITE_REPO ?? 'OWNER/REPO'}`
// not /releases/latest: that 404s until a first non-pre-release exists
const RELEASES = `${REPO}/releases`

const SYSTEMS = [
  { name: 'Windows', sends: true },
  { name: 'macOS', sends: true },
  { name: 'GNOME 45+', sends: true },
  { name: 'KDE Plasma 6.1+', sends: true },
  { name: 'Sway, Hyprland, Wayfire', sends: true },
  { name: 'X11', sends: false },
  { name: 'Android 13+', sends: false },
]

export default function Page() {
  const { t } = useTranslation()
  const lang = getLang(usePageContext())
  const yes = t('compat.yes')

  return (
    <>
      <div className="blue">
        <header className="wrap nav">
          <a className="wordmark" href={langHref(lang)}>
            <img src={logo} alt="" width="36" height="36" />
            allonzy
          </a>
          <nav>
            <a className="nav-section" href="#compat">
              {t('nav.compat')}
            </a>
            <a href={REPO}>GitHub</a>
            {/* key: closes the menu once the language changed */}
            <details className="langs" key={lang}>
              <summary aria-label={`${t('nav.language')}: ${LANGS[lang].label}`}>{LANGS[lang].label}</summary>
              <ul>
                {LANG_CODES.map((l) => (
                  <li key={l}>
                    <a href={langHref(l)} lang={LANGS[l].tag} hrefLang={LANGS[l].tag} aria-current={l === lang ? 'page' : undefined}>
                      {LANGS[l].label}
                    </a>
                  </li>
                ))}
              </ul>
            </details>
            <a className="button" href="https://gallifree.app">
              {t('nav.projects')}
            </a>
          </nav>
        </header>
        <section className="wrap hero">
          <h1>{t('hero.title')}</h1>
          <div className="hero-side">
            <p>{t('hero.sub')}</p>
            <a className="button" href="#download">
              {t('hero.cta')}
            </a>
          </div>
        </section>
        <Stage />
      </div>

      <main>
        <section className="wrap">
          <h2>{t('steps.title')}</h2>
          <ol className="steps">
            {(['install', 'add', 'authorize'] as const).map((k) => (
              <li key={k}>
                <h3>{t(`steps.${k}.title`)}</h3>
                <p>{t(`steps.${k}.text`)}</p>
              </li>
            ))}
          </ol>
        </section>

        <section className="wrap">
          <h2>{t('features.title')}</h2>
          <dl className="features">
            {(['clipboard', 'gestures', 'encrypted', 'release', 'frontends', 'open'] as const).map((k) => (
              <div key={k}>
                <dt>{t(`features.${k}.title`)}</dt>
                <dd>{t(`features.${k}.text`)}</dd>
              </div>
            ))}
          </dl>
        </section>

        <section className="wrap" id="compat">
          <h2>{t('compat.title')}</h2>
          <table>
            <thead>
              <tr>
                <th scope="col">{t('compat.system')}</th>
                <th scope="col">{t('compat.sends')}</th>
                <th scope="col">{t('compat.receives')}</th>
              </tr>
            </thead>
            <tbody>
              {SYSTEMS.map((s) => (
                <tr key={s.name}>
                  <th scope="row">{s.name}</th>
                  <td data-yes={s.sends}>{s.sends ? yes : t('compat.notYet')}</td>
                  <td data-yes>{yes}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="note">{t('compat.note')}</p>
        </section>
      </main>

      <section className="blue download" id="download">
        <div className="wrap">
          <h2>{t('download.title')}</h2>
          <p>{t('download.text')}</p>
        </div>
        <div className="wrap os-row">
          <a className="os screen-0" href={RELEASES}>
            <strong>macOS</strong>
            <span>Intel, Apple Silicon</span>
          </a>
          <a className="os screen-1" href={RELEASES}>
            <strong>Linux</strong>
            <span>x86_64, arm64</span>
          </a>
          <a className="os screen-2" href={RELEASES}>
            <strong>Windows 11</strong>
            <span>x86_64, arm64</span>
          </a>
          <a className="os screen-3" href={RELEASES}>
            <strong>Android 13+</strong>
            <span>arm64</span>
          </a>
        </div>
        <p className="wrap note">
          <Trans i18nKey="download.mac" components={{ code: <code /> }} />
        </p>
        <footer className="wrap">
          <p>
            <Trans i18nKey="footer.fork" components={{ a: <a href="https://github.com/feschber/lan-mouse" /> }} />
          </p>
          <p>GPL-3.0-or-later</p>
        </footer>
      </section>
    </>
  )
}
