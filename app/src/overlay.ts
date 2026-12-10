import { invoke } from '@tauri-apps/api/core'

export interface RewardOverlayVisibility {
  visible: boolean
  cards: number
  revision: number
}

export function showRewardOverlay() {
  return invoke<RewardOverlayVisibility>('show_reward_overlay')
}

export function hideRewardOverlay() {
  return invoke<RewardOverlayVisibility>('hide_reward_overlay')
}

export function getRewardOverlayVisibility() {
  return invoke<RewardOverlayVisibility>('get_reward_overlay_visibility')
}
