import { NavLink } from 'react-router-dom'
import {
  LayoutDashboard,
  Table2,
  Database,
  Code2,
  Settings,
  Search,
  Network,
  Brain,
  Shield,
  Zap,
  Bot,
  KeyRound,
  HardDrive,
  GitBranch,
  Sparkles,
  Wrench,
  Eye,
  Share2,
  Layers,
  Upload,
  BarChart3,
  FolderOpen,
  CloudUpload,
  Clock,
  ShieldCheck,
  CalendarClock,
  FileText,
  ScrollText,
  Gauge,
  Users,
  Timer,
  FlaskConical,
  TrendingUp as TrendIcon,
  AlertTriangle,
} from 'lucide-react'
import { cn } from '../lib/utils'

const navGroups = [
  {
    title: '核心',
    items: [
      { to: '/', icon: LayoutDashboard, label: '概览' },
      { to: '/tables', icon: Table2, label: '表管理' },
      { to: '/browser', icon: Database, label: '数据浏览' },
      { to: '/bulk-import', icon: Upload, label: '批量导入' },
      { to: '/data-import', icon: FolderOpen, label: '数据迁移' },
      { to: '/external-sources', icon: CloudUpload, label: '外部数据源' },
      { to: '/data-integration', icon: Layers, label: '数据接入总览' },
      { to: '/migration-tasks', icon: Clock, label: '迁移任务' },
      { to: '/migration-verify', icon: ShieldCheck, label: '迁移验证' },
      { to: '/migration-schedules', icon: CalendarClock, label: '迁移调度' },
      { to: '/migration-versions', icon: FileText, label: '迁移版本' },
      { to: '/audit-log', icon: ScrollText, label: '审计日志' },
      { to: '/query', icon: Code2, label: '查询编辑器' },
    ],
  },
  {
    title: 'AI 能力',
    items: [
      { to: '/vector', icon: Search, label: '向量检索' },
      { to: '/vector-tools', icon: Layers, label: '向量工具集' },
      { to: '/graph', icon: Network, label: '图谱浏览器' },
      { to: '/graph-advanced', icon: Share2, label: '高级图谱' },
      { to: '/memory', icon: Brain, label: 'Agent Memory' },
      { to: '/embed', icon: Sparkles, label: 'Embedding' },
      { to: '/columnar', icon: BarChart3, label: '列式存储' },
      { to: '/vector-index', icon: Wrench, label: '索引维护' },
      { to: '/views', icon: Eye, label: '视图管理' },
    ],
  },
  {
    title: '运维',
    items: [
      { to: '/cluster', icon: Network, label: '集群管理' },
      { to: '/backup', icon: HardDrive, label: '备份恢复' },
      { to: '/transact', icon: GitBranch, label: '事务管理' },
      { to: '/watch', icon: Eye, label: '实时订阅' },
    ],
  },
  {
    title: '测试中心',
    items: [
      { to: '/testhub', icon: FlaskConical, label: '夜巡总览' },
      { to: '/testhub/trends', icon: TrendIcon, label: '性能趋势' },
      { to: '/testhub/baselines', icon: Gauge, label: '基线管理' },
      { to: '/testhub/failures', icon: AlertTriangle, label: '失败台账' },
    ],
  },
  {
    title: '系统',
    items: [
      { to: '/users', icon: Users, label: '用户与角色' },
      { to: '/slow-queries', icon: Timer, label: '慢查询' },
      { to: '/entity-relations', icon: Share2, label: 'ER 图' },
      { to: '/gpu', icon: Zap, label: 'GPU 加速' },
      { to: '/crypto', icon: Shield, label: '国密安全' },
      { to: '/config', icon: Settings, label: '配置管理' },
      { to: '/performance', icon: Gauge, label: '性能调优' },
      { to: '/storage-tier', icon: HardDrive, label: '存储分层' },
      { to: '/settings', icon: KeyRound, label: '连接设置' },
    ],
  },
]

export default function Sidebar() {
  return (
    <aside className="flex h-screen w-56 flex-col border-r border-border bg-bg-panel">
      <div className="flex h-14 items-center gap-2 border-b border-border px-4">
        <Database className="h-5 w-5 text-accent" />
        <span className="text-sm font-semibold text-text-primary">PKS-DB</span>
        <span className="rounded bg-accent-dim px-1.5 py-0.5 text-[10px] text-accent">Dashboard</span>
      </div>

      <nav className="flex-1 overflow-y-auto py-3">
        {navGroups.map((group) => (
          <div key={group.title} className="mb-4">
            <div className="px-4 pb-1.5 text-[11px] font-medium uppercase tracking-wider text-text-muted">
              {group.title}
            </div>
            {group.items.map((item) => (
              <NavLink
                key={item.to}
                to={item.to}
                end={item.to === '/'}
                className={({ isActive }) =>
                  cn(
                    'flex items-center gap-2.5 px-4 py-2 text-sm transition-colors',
                    isActive
                      ? 'bg-accent-dim text-accent'
                      : 'text-text-secondary hover:bg-bg-hover hover:text-text-primary',
                  )
                }
              >
                <item.icon className="h-4 w-4 shrink-0" />
                <span>{item.label}</span>
              </NavLink>
            ))}
          </div>
        ))}
      </nav>

      <div className="border-t border-border p-3">
        <NavLink
          to="/copilot"
          className={({ isActive }) =>
            cn(
              'flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm transition-colors',
              isActive
                ? 'bg-accent-dim text-accent'
                : 'bg-bg-card text-text-secondary hover:bg-bg-hover hover:text-text-primary',
            )
          }
        >
          <Bot className="h-4 w-4 shrink-0" />
          <span>Copilot</span>
        </NavLink>
      </div>
    </aside>
  )
}