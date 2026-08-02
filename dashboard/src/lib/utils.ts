import { clsx, type ClassValue } from 'clsx'
import { twMerge } from 'tailwind-merge'

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs))
}

/** 格式化数字（带千分位） */
export function formatNumber(n: number): string {
  if (n >= 1_000_000) return (n / 1_000_000).toFixed(1) + 'M'
  if (n >= 1_000) return (n / 1_000).toFixed(1) + 'K'
  return String(n)
}

/** 格式化延迟（微秒 → 可读） */
export function formatLatency(us: number): string {
  if (us >= 1_000_000) return (us / 1_000_000).toFixed(2) + 's'
  if (us >= 1_000) return (us / 1_000).toFixed(1) + 'ms'
  return us + 'μs'
}

/** 格式化百分比 */
export function formatPercent(v: number): string {
  return (v * 100).toFixed(1) + '%'
}