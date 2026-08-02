import { Construction } from 'lucide-react'

export default function Placeholder({ title, icon: Icon = Construction }: { title: string; icon?: any }) {
  return (
    <div className="animate-fade-in flex h-full flex-col items-center justify-center gap-3">
      <Icon className="h-12 w-12 text-text-muted" />
      <h1 className="text-lg font-medium text-text-primary">{title}</h1>
      <p className="text-sm text-text-muted">此页面正在建设中，请通过查询编辑器使用 DSQP 操作。</p>
    </div>
  )
}