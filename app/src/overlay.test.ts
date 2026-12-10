import { beforeEach, describe, expect, it, vi } from 'vitest'

const coreMock = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => coreMock)

import { hideRewardOverlay, showRewardOverlay } from './overlay'

describe('reward overlay window actions', () => {
  beforeEach(() => { coreMock.invoke.mockReset() })

  it('returns the native preview completion rather than assuming four cards', async () => {
    const shown = { visible: true, cards: 2, revision: 3 }
    coreMock.invoke.mockResolvedValue(shown)
    await expect(showRewardOverlay()).resolves.toEqual(shown)
    expect(coreMock.invoke).toHaveBeenCalledWith('show_reward_overlay')
  })

  it('reports a native hide failure to the toggle', async () => {
    coreMock.invoke.mockRejectedValue(new Error('window unavailable'))
    await expect(hideRewardOverlay()).rejects.toThrow('window unavailable')
    expect(coreMock.invoke).toHaveBeenCalledWith('hide_reward_overlay')
  })
})
