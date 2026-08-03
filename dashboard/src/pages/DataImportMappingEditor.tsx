import { useState } from 'react'

const TRANSFORM_OPTIONS = [
  { value: 'Direct', label: '直接映射' },
  { value: 'ToString', label: '转字符串' },
  { value: 'ParseInt', label: '解析整数' },
  { value: 'ParseFloat', label: '解析浮点' },
  { value: 'ToMillis', label: '时间→毫秒' },
  { value: 'EnumToString', label: '枚举→字符串' },
]

export interface FieldMappingDto {
  source_field: string
  target_field: string
  source_type: string
  target_type: string
  transform: string
  risk?: {
    type: string
    message: string
    severity: number
  }
}

interface MappingEditorProps {
  mappings: FieldMappingDto[]
  onMappingsChange: (mappings: FieldMappingDto[]) => void
  previewRowsCount: number
  onReset?: () => void
}

/**
 * 映射编辑表格（DataImport 子组件）
 *
 * 功能：
 * - 展示源/目标字段、类型、转换规则
 * - 内联编辑目标字段名和转换规则
 * - 删除单条映射
 * - HTML5 拖拽排序
 * - 风险行高亮
 */
export default function MappingEditor({
  mappings,
  onMappingsChange,
  previewRowsCount,
  onReset,
}: MappingEditorProps) {
  const [dragIndex, setDragIndex] = useState<number | null>(null)

  function updateMappingField(i: number, field: keyof FieldMappingDto, value: string) {
    onMappingsChange(
      mappings.map((m, idx) => (idx === i ? { ...m, [field]: value } : m)),
    )
  }

  function removeMapping(i: number) {
    onMappingsChange(mappings.filter((_, idx) => idx !== i))
  }

  function onDragStart(i: number) {
    setDragIndex(i)
  }
  function onDragOver(e: React.DragEvent, _i: number) {
    e.preventDefault()
  }
  function onDrop(targetIdx: number) {
    if (dragIndex === null || dragIndex === targetIdx) {
      setDragIndex(null)
      return
    }
    const next = [...mappings]
    const [moved] = next.splice(dragIndex, 1)
    next.splice(targetIdx, 0, moved)
    onMappingsChange(next)
    setDragIndex(null)
  }

  return (
    <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
      <div className="mb-3 flex items-center justify-between">
        <span className="text-xs text-text-secondary">
          拖拽行排序 · 点击编辑目标字段/转换规则 · 删除不需要的映射
        </span>
        {onReset && (
          <button onClick={onReset} className="text-[11px] text-accent hover:underline">
            重置映射
          </button>
        )}
      </div>
      <div className="overflow-x-auto">
        <table className="w-full text-xs">
          <thead>
            <tr className="border-b border-border text-text-muted">
              <th className="w-6 py-2"></th>
              <th className="py-2 text-left font-medium">源字段</th>
              <th className="py-2 text-left font-medium">源类型</th>
              <th className="py-2 text-center font-medium"></th>
              <th className="py-2 text-left font-medium">目标字段</th>
              <th className="py-2 text-left font-medium">目标类型</th>
              <th className="py-2 text-left font-medium">转换规则</th>
              <th className="py-2 text-center font-medium">风险</th>
              <th className="w-8 py-2"></th>
            </tr>
          </thead>
          <tbody>
            {mappings.map((m, i) => (
              <tr
                key={i}
                draggable
                onDragStart={() => onDragStart(i)}
                onDragOver={(e) => onDragOver(e, i)}
                onDrop={() => onDrop(i)}
                className={`border-b border-border/50 ${dragIndex === i ? 'opacity-40' : ''} ${m.risk ? 'bg-warning/5' : ''}`}
              >
                <td className="py-2 cursor-grab active:cursor-grabbing text-text-muted">
                  <span className="inline-block">⋮⋮</span>
                </td>
                <td className="py-2 text-text-primary">{m.source_field}</td>
                <td className="py-2 font-mono text-text-muted">{m.source_type}</td>
                <td className="py-2 text-center">
                  <span className="inline-block">→</span>
                </td>
                <td className="py-2">
                  <input
                    value={m.target_field}
                    onChange={(e) => updateMappingField(i, 'target_field', e.target.value)}
                    className="w-full rounded border border-border bg-bg-panel px-1.5 py-0.5 text-xs text-text-primary focus:border-accent focus:outline-none"
                  />
                </td>
                <td className="py-2 font-mono text-text-muted">{m.target_type}</td>
                <td className="py-2">
                  <select
                    value={m.transform}
                    onChange={(e) => updateMappingField(i, 'transform', e.target.value)}
                    className="w-full rounded border border-border bg-bg-panel px-1.5 py-0.5 text-[11px] text-text-primary focus:border-accent focus:outline-none"
                  >
                    {TRANSFORM_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </td>
                <td className="py-2 text-center">
                  {m.risk ? (
                    <span className="text-warning">⚠</span>
                  ) : (
                    <span className="text-success">✓</span>
                  )}
                </td>
                <td className="py-2">
                  <button
                    onClick={() => removeMapping(i)}
                    className="rounded p-0.5 text-text-muted hover:bg-danger/5 hover:text-danger"
                  >
                    ✕
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="text-[11px] text-text-muted">
        共 {mappings.length} 个字段映射（预览 {previewRowsCount} 行数据）
      </p>
    </div>
  )
}
