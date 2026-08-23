import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Loader2 } from 'lucide-react'
import { api, type MappingTemplateDto } from '../lib/api'

interface TemplateManagerProps {
  preview: any
  editableMappings: any[]
  onApplyMappings: (mappings: any[]) => void
}

/**
 * 映射模板管理器（DataImport 子组件）——自包含模板 CRUD。
 *
 * 功能：
 * - 保存当前映射为模板
 * - 加载模板列表
 * - 套用模板映射到当前预览（通过 onApplyMappings 回调）
 * - 记录使用次数
 * - 删除模板
 *
 * 所有模板 API 调用和错误状态都在组件内部管理，
 * 父组件只需提供 `onApplyMappings` 来将模板映射写入编辑状态。
 */
export default function TemplateManager({
  preview,
  editableMappings,
  onApplyMappings,
}: TemplateManagerProps) {
  // 服务端状态 useQuery 化（plan31 3.3）：模板清单自动拉取（原手动"加载"按钮语义
  // 保留为 refetch 兜底）；模板 CRUD 后 refetch 保持新鲜。
  const templatesQuery = useQuery({
    queryKey: ['mapping-templates'],
    queryFn: () => api.templateList().then((r) => (r.data.templates || []) as MappingTemplateDto[]),
  })
  const templates = templatesQuery.data || []
  const templatesLoaded = templatesQuery.isSuccess || templatesQuery.isError
  const [templateName, setTemplateName] = useState('')
  const [savingTemplate, setSavingTemplate] = useState(false)
  const [templateError, setTemplateError] = useState(templatesQuery.error?.message || '')

  function loadTemplates() {
    templatesQuery.refetch()
  }

  async function saveAsTemplate() {
    if (!preview || !templateName.trim()) return
    setSavingTemplate(true)
    setTemplateError('')
    try {
      await api.templateSave({
        name: templateName.trim(),
        source_type: preview.source_type || 'CSV',
        target_table: preview.target_table || 'imported_table',
        mappings: editableMappings.length > 0 ? editableMappings : preview.mappings,
        use_count: 0,
        last_used: undefined,
      })
      setTemplateName('')
      await loadTemplates()
    } catch (e: any) {
      setTemplateError(e.message)
    } finally {
      setSavingTemplate(false)
    }
  }

  async function handleLoadTemplate(name: string) {
    setTemplateError('')
    try {
      const resp = await api.templateLoad(name)
      const tpl = resp.data
      if (!preview) {
        setTemplateError('请先预览文件，再套用模板映射规则')
        return
      }
      onApplyMappings(tpl.mappings)
    } catch (e: any) {
      setTemplateError(e.message)
    }
  }

  async function handleUseTemplate(name: string) {
    setTemplateError('')
    try {
      await api.templateUse(name)
      await loadTemplates()
    } catch (e: any) {
      setTemplateError(e.message)
    }
  }

  async function handleDeleteTemplate(name: string) {
    setTemplateError('')
    try {
      await api.templateDelete(name)
      await loadTemplates()
    } catch (e: any) {
      setTemplateError(e.message)
    }
  }

  return (
    <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
      <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
        <span className="inline-block">📑</span>
        映射模板
        {!templatesLoaded && (
          <button onClick={loadTemplates} className="ml-auto text-xs text-accent hover:underline">
            加载模板列表
          </button>
        )}
      </h2>

      {/* 保存模板 */}
      <div className="flex gap-2">
        <input
          value={templateName}
          onChange={(e) => setTemplateName(e.target.value)}
          placeholder="模板名称（如：PostgreSQL → 用户表）"
          className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
        />
        <button
          onClick={saveAsTemplate}
          disabled={savingTemplate || !preview || !templateName.trim()}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
        >
          {savingTemplate ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <span className="inline-block">💾</span>}
          保存当前映射
        </button>
      </div>

      {/* 模板错误 */}
      {templateError && (
        <div className="flex items-center gap-2 rounded-lg border border-danger/30 bg-danger/5 px-3 py-1.5 text-xs text-danger">
          <span className="inline-block">⚠</span>
          {templateError}
        </div>
      )}

      {/* 已保存模板列表 */}
      {templatesLoaded && templates.length > 0 && (
        <div className="space-y-1.5">
          <div className="text-xs text-text-secondary">已保存模板（{templates.length}）</div>
          {templates.map((tpl) => (
            <div
              key={tpl.name}
              className="flex items-center gap-2 rounded-lg border border-border/60 bg-bg-panel px-3 py-2"
            >
              <div className="flex-1 min-w-0">
                <div className="text-xs font-medium text-text-primary truncate">{tpl.name}</div>
                <div className="text-[11px] text-text-muted">
                  {tpl.source_type} → {tpl.target_table} · 使用 {tpl.use_count} 次
                  {tpl.last_used && ` · ${new Date(tpl.last_used).toLocaleDateString()}`}
                </div>
              </div>
              <button
                onClick={() => handleLoadTemplate(tpl.name)}
                title="套用此模板的映射规则到当前预览"
                className="flex items-center gap-1 rounded px-2 py-1 text-[11px] text-accent hover:bg-bg-hover"
              >
                <span className="inline-block">→</span> 套用
              </button>
              <button
                onClick={() => handleUseTemplate(tpl.name)}
                title="记录一次使用"
                className="rounded px-1.5 py-1 text-text-muted hover:bg-bg-hover"
              >
                <span className="inline-block">🕒</span>
              </button>
              <button
                onClick={() => handleDeleteTemplate(tpl.name)}
                title="删除模板"
                className="rounded px-1.5 py-1 text-danger hover:bg-danger/5"
              >
                <span className="inline-block">🗑</span>
              </button>
            </div>
          ))}
        </div>
      )}
      {templatesLoaded && templates.length === 0 && (
        <div className="text-xs text-text-muted italic">暂无保存的模板</div>
      )}
    </div>
  )
}
