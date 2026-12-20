/**
 * Глобальные popover-подсказки для элементов с атрибутом `data-tip`.
 *
 * Используется один fixed-элемент в body, поэтому подсказки не обрезаются
 * контейнерами с `overflow: hidden` (например, карточками треков).
 */
let tip: HTMLDivElement | null = null
let current: HTMLElement | null = null
let installed = false
let raf = 0

function ensureTip(): HTMLDivElement {
  if (!tip) {
    tip = document.createElement('div')
    tip.className = 'app-tooltip'
    tip.setAttribute('role', 'tooltip')
    document.body.appendChild(tip)
  }
  return tip
}

function targetFrom(event: Event): HTMLElement | null {
  const el = event.target as Element | null
  return (el?.closest?.('[data-tip]') as HTMLElement | null) ?? null
}

function hide() {
  current = null
  cancelAnimationFrame(raf)
  tip?.classList.remove('visible', 'below')
}

function place(target: HTMLElement) {
  const text = target.getAttribute('data-tip')?.trim()
  if (!text) {
    hide()
    return
  }
  current = target
  const el = ensureTip()
  el.textContent = text
  el.classList.remove('visible', 'below')

  const rect = target.getBoundingClientRect()
  const tipRect = el.getBoundingClientRect()
  let top = rect.top - tipRect.height - 10
  let below = false
  if (top < 6) {
    top = rect.bottom + 10
    below = true
  }
  let left = rect.left + rect.width / 2 - tipRect.width / 2
  left = Math.max(6, Math.min(left, window.innerWidth - tipRect.width - 6))
  const arrowX = rect.left + rect.width / 2 - left
  const clampedArrow = Math.max(10, Math.min(tipRect.width - 10, arrowX))

  el.style.left = `${Math.round(left)}px`
  el.style.top = `${Math.round(top)}px`
  el.style.setProperty('--tip-arrow-x', `${Math.round(clampedArrow)}px`)
  if (below) el.classList.add('below')

  cancelAnimationFrame(raf)
  raf = requestAnimationFrame(() => el.classList.add('visible'))
}

/** Подключает делегированные обработчики подсказок (вызывается один раз). */
export function initTooltips() {
  if (installed) return
  installed = true

  document.addEventListener('pointerover', e => {
    const target = targetFrom(e)
    if (target && target !== current) place(target)
  })
  document.addEventListener('pointerout', e => {
    const target = targetFrom(e)
    if (!target || current !== target) return
    const related = e.relatedTarget as Node | null
    if (related && target.contains(related)) return
    hide()
  })
  document.addEventListener('focusin', e => {
    const target = targetFrom(e)
    if (target) place(target)
  })
  document.addEventListener('focusout', e => {
    if (current && current === e.target) hide()
  })
  document.addEventListener('pointerdown', hide, true)
  window.addEventListener('scroll', () => current && place(current), true)
  window.addEventListener('resize', hide)
  window.addEventListener('blur', hide)
}
