const MONSTER: Record<string, string> = {
  DRAGON: '小龙',
  BARON_NASHOR: '大龙',
  RIFTHERALD: '先锋',
  HORDE: '虚空巢虫',
  ATAKHAN: '阿塔坎'
}

/** 野怪类型中文（未知类型原样返回） */
export function monsterLabel(type: string): string {
  return MONSTER[type] ?? type
}
