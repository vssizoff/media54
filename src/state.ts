/**
 * Глобальное реактивное состояние фронтенда: текущая сцена (`stage:state`),
 * состояние mpv-плеера (`player:state`), список мониторов и кэш waveform.
 * События backend-а транслируются в CustomEvent-ы на window для компонентов.
 */
import { reactive } from 'vue'
import { api, onEvent } from './api'
import type { CollectionChanged, MonitorInfo, PlayerState, StageState } from './types'

export const emptyStage = (collectionId: string | null = null): StageState => ({
  active: false,
  collectionId,
  itemId: null,
  kind: null,
  title: '',
  path: null,
  thumbPath: null,
  page: 0,
  pages: 0,
  pagePath: null,
  playing: false,
  duration: 0,
  blocked: false
})

export const emptyPlayer = (
  collectionId: string | null = null,
  itemId: string | null = null
): PlayerState => ({
  active: false,
  collectionId,
  itemId,
  position: 0,
  duration: 0,
  paused: true,
  playing: false,
  effectiveVolume: 1
})

export const appState = reactive({
  stages: {} as Record<string, StageState>,
  /** Активные плееры по коллекциям: collectionId -> itemId -> PlayerState. */
  trackPlayers: {} as Record<string, Record<string, PlayerState>>,
  previewCollectionId: null as string | null,
  monitors: [] as MonitorInfo[],
  ready: false
})

/** Гарантирует наличие реактивных записей stage/players для коллекции. */
export function ensureCollectionState(collectionId: string): void {
  if (!appState.stages[collectionId]) {
    appState.stages[collectionId] = emptyStage(collectionId)
  }
  if (!appState.trackPlayers[collectionId]) {
    appState.trackPlayers[collectionId] = {}
  }
}

/** Состояние плеера конкретного трека (неактивное, если трек не играет). */
export function playerForItem(collectionId: string, itemId: string): PlayerState {
  return appState.trackPlayers[collectionId]?.[itemId] ?? emptyPlayer(collectionId, itemId)
}

/** Полностью заменяет карту активных плееров коллекции. */
export function replaceTrackPlayers(collectionId: string, states: PlayerState[]): void {
  const map: Record<string, PlayerState> = {}
  for (const ps of states) {
    if (ps.active && ps.itemId) map[ps.itemId] = ps
  }
  appState.trackPlayers[collectionId] = map
}

export const waveformCache = reactive<Record<string, number[]>>({})
const waveformLoading: Record<string, Promise<number[]> | undefined> = {}

export function waveformKey(collectionId: string, itemId: string): string {
  return `${collectionId}:${itemId}`
}

export async function loadWaveform(collectionId: string, itemId: string): Promise<number[]> {
  const key = waveformKey(collectionId, itemId)
  if (waveformCache[key]) return waveformCache[key]
  if (waveformLoading[key]) return waveformLoading[key]!
  waveformLoading[key] = api
    .ensureWaveform(collectionId, itemId)
    .then(peaks => {
      waveformCache[key] = peaks || []
      delete waveformLoading[key]
      return waveformCache[key]
    })
    .catch(err => {
      console.warn('[waveform] failed:', err)
      delete waveformLoading[key]
      waveformCache[key] = []
      return []
    })
  return waveformLoading[key]!
}

let initialized = false

export async function initAppEvents(): Promise<void> {
  if (initialized) return
  initialized = true
  await Promise.all([
    onEvent<StageState>('stage:state', payload => {
      const cid = payload.collectionId
      if (!cid) return
      appState.stages[cid] = payload
      if (payload.active) {
        appState.previewCollectionId = cid
      } else if (appState.previewCollectionId === cid) {
        const another = Object.entries(appState.stages).find(
          ([id, stage]) => id !== cid && stage.active
        )
        if (another) appState.previewCollectionId = another[0]
      }
    }),
    onEvent<PlayerState>('player:state', payload => {
      const cid = payload.collectionId
      const iid = payload.itemId
      if (!cid || !iid) return
      if (!appState.trackPlayers[cid]) appState.trackPlayers[cid] = {}
      if (payload.active) {
        appState.trackPlayers[cid][iid] = payload
      } else {
        delete appState.trackPlayers[cid][iid]
      }
    }),
    onEvent('collections:changed', () => {
      window.dispatchEvent(new CustomEvent('media54:collections-changed'))
    }),
    onEvent<CollectionChanged>('collection:changed', payload => {
      window.dispatchEvent(new CustomEvent('media54:collection-changed', { detail: payload }))
    }),
    onEvent<unknown>('import:progress', payload => {
      window.dispatchEvent(new CustomEvent('media54:import-progress', { detail: payload }))
    }),
    onEvent<unknown>('archive:progress', payload => {
      window.dispatchEvent(new CustomEvent('media54:archive-progress', { detail: payload }))
    })
  ])
  try {
    const [stage, monitors] = await Promise.all([api.stageGet(), api.listMonitors()])
    if (stage?.collectionId) {
      appState.stages[stage.collectionId] = stage
      if (stage.active) appState.previewCollectionId = stage.collectionId
      const states = await api.playersGetStates(stage.collectionId)
      replaceTrackPlayers(stage.collectionId, states || [])
    }
    appState.monitors = monitors || []
  } catch (e) {
    console.warn('[state] initial load failed:', e)
  }
  appState.ready = true
  // monitors may change while running; refresh when window focused
  window.addEventListener('focus', async () => {
    try {
      appState.monitors = await api.listMonitors()
    } catch {
      /* ignore */
    }
  })
}

export function resetStageLocal(collectionId?: string | null): void {
  if (collectionId) {
    appState.stages[collectionId] = emptyStage(collectionId)
    appState.trackPlayers[collectionId] = {}
  } else {
    appState.stages = {}
    appState.trackPlayers = {}
  }
}
