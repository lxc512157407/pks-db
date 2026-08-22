import { useEffect, useState } from 'react'
import { Users as UsersIcon, KeyRound, Plus, Trash2, Shield, Loader2, Copy, Check, RefreshCw } from 'lucide-react'
import { api, type AdminRoleView, type AdminUserView, type CredentialView } from '../lib/api'

/**
 * 用户与角色管理（plan31 2.1）。
 *
 * - 用户区：列表/创建/角色多选/enabled 开关/删用户；凭证管理
 *   （发 per-user API Key——明文仅一次性展示 + 复制；设密码；吊销）。
 * - 角色区：权限矩阵列表（builtin 徽标只读；自定义可建/改/删）。
 * - 破坏性操作 window.confirm；后端另有 confirm:"yes" 协议级门。
 */

export default function Users() {
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [users, setUsers] = useState<AdminUserView[]>([])
  const [roles, setRoles] = useState<AdminRoleView[]>([])

  // 创建用户表单
  const [showCreate, setShowCreate] = useState(false)
  const [newUserId, setNewUserId] = useState('')
  const [newUserKind, setNewUserKind] = useState<'user' | 'service'>('user')
  const [newUserRoles, setNewUserRoles] = useState<string[]>([])
  const [newTenantId, setNewTenantId] = useState('')
  const [busy, setBusy] = useState(false)

  // 凭证管理弹层
  const [credUser, setCredUser] = useState<AdminUserView | null>(null)
  const [credentials, setCredentials] = useState<CredentialView[]>([])
  const [credLoading, setCredLoading] = useState(false)
  const [newPassword, setNewPassword] = useState('')
  const [oneTimeKey, setOneTimeKey] = useState('')
  const [copied, setCopied] = useState(false)

  // 角色编辑
  const [showRoleEditor, setShowRoleEditor] = useState(false)
  const [editingRole, setEditingRole] = useState<{ name: string; permissions: { privilege: string; resource: string; grantable: boolean }[]; is_builtin: boolean } | null>(null)

  async function load() {
    setLoading(true)
    setError('')
    try {
      const [u, r] = await Promise.all([api.listUsers(), api.listRoles()])
      setUsers(u.data?.users || [])
      setRoles(r.data?.roles || [])
    } catch (e: any) {
      setError(e.message || '加载失败')
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => { load() }, [])

  function flash(msg: string) {
    setNotice(msg)
    setTimeout(() => setNotice(''), 4000)
  }

  async function createUser() {
    if (!newUserId.trim()) return
    setBusy(true)
    try {
      await api.createUser({ user_id: newUserId.trim(), kind: newUserKind, roles: newUserRoles, tenant_id: newTenantId.trim() })
      flash(`用户 ${newUserId} 已创建`)
      setShowCreate(false)
      setNewUserId(''); setNewUserRoles([]); setNewTenantId('')
      load()
    } catch (e: any) { setError(e.message) } finally { setBusy(false) }
  }

  async function toggleEnabled(u: AdminUserView) {
    if (!u.enabled || window.confirm(`禁用用户 ${u.user_id}？其全部会话将立即失效。`)) {
      try {
        await api.updateUser(u.user_id, { enabled: !u.enabled })
        flash(`${u.user_id} 已${u.enabled ? '禁用' : '启用'}`)
        load()
      } catch (e: any) { setError(e.message) }
    }
  }

  async function changeRoles(u: AdminUserView) {
    const current = u.roles.join(', ')
    const input = window.prompt(`修改 ${u.user_id} 的角色（逗号分隔，可用：${roles.map(r => r.name).join(', ')}）`, current)
    if (input === null) return
    const next = input.split(',').map(s => s.trim()).filter(Boolean)
    try {
      await api.updateUser(u.user_id, { roles: next })
      flash(`${u.user_id} 角色已更新（其会话已重置，需重新登录）`)
      load()
    } catch (e: any) { setError(e.message) }
  }

  async function deleteUser(u: AdminUserView) {
    if (!window.confirm(`删除用户 ${u.user_id}？其全部凭证与会话将一并清除，操作不可恢复。`)) return
    try {
      await api.deleteUser(u.user_id)
      flash(`用户 ${u.user_id} 已删除`)
      load()
    } catch (e: any) { setError(e.message) }
  }

  async function openCredentials(u: AdminUserView) {
    setCredUser(u)
    setOneTimeKey(''); setCopied(false); setNewPassword('')
    setCredLoading(true)
    try {
      const r = await api.listCredentials(u.user_id)
      setCredentials(r.data?.credentials || [])
    } catch (e: any) { setError(e.message) } finally { setCredLoading(false) }
  }

  async function issueApiKey() {
    if (!credUser) return
    setBusy(true)
    try {
      const r = await api.createCredential(credUser.user_id, { kind: 'api_key' })
      setOneTimeKey(r.data?.api_key || '')
      const list = await api.listCredentials(credUser.user_id)
      setCredentials(list.data?.credentials || [])
    } catch (e: any) { setError(e.message) } finally { setBusy(false) }
  }

  async function setPassword() {
    if (!credUser || newPassword.length < 8) { setError('密码至少 8 位'); return }
    setBusy(true)
    try {
      await api.createCredential(credUser.user_id, { kind: 'password', password: newPassword })
      setNewPassword('')
      flash('密码凭证已创建')
      const list = await api.listCredentials(credUser.user_id)
      setCredentials(list.data?.credentials || [])
    } catch (e: any) { setError(e.message) } finally { setBusy(false) }
  }

  async function revokeCredential(c: CredentialView) {
    if (!credUser) return
    if (!window.confirm(`吊销凭证 ${c.cred_id.slice(0, 8)}…（${c.kind}）？该用户的全部会话将立即失效。`)) return
    try {
      await api.deleteCredential(credUser.user_id, c.cred_id)
      flash('凭证已吊销')
      const list = await api.listCredentials(credUser.user_id)
      setCredentials(list.data?.credentials || [])
    } catch (e: any) { setError(e.message) }
  }

  function copyKey() {
    navigator.clipboard?.writeText(oneTimeKey).then(() => {
      setCopied(true)
      setTimeout(() => setCopied(false), 2000)
    }).catch(() => {
      // 剪贴板 API 不可用（非安全上下文）——退化为全选提示
      flash('请手动复制下方密钥')
    })
  }

  async function saveRole() {
    if (!editingRole) return
    setBusy(true)
    try {
      if (editingRole.is_builtin) throw new Error('内置角色不可修改')
      if (roles.some(r => r.name === editingRole.name)) {
        await api.updateRole(editingRole.name, editingRole.permissions)
      } else {
        await api.createRole({ name: editingRole.name, permissions: editingRole.permissions })
      }
      flash(`角色 ${editingRole.name} 已保存`)
      setShowRoleEditor(false); setEditingRole(null)
      load()
    } catch (e: any) { setError(e.message) } finally { setBusy(false) }
  }

  async function deleteRole(r: AdminRoleView) {
    if (!window.confirm(`删除角色 ${r.name}？仍持有该角色的用户将在下次求值时失去对应权限。`)) return
    try {
      await api.deleteRole(r.name)
      flash(`角色 ${r.name} 已删除`)
      load()
    } catch (e: any) { setError(e.message) }
  }

  const PRIVILEGES = ['Select', 'Insert', 'Update', 'Delete', 'Drop', 'CreateTable', 'Alter', 'Truncate', 'Backup', 'Export', 'Execute', 'TransactionControl', 'ManageUsers', 'ManageRoles', 'ClusterAdmin', 'CreateNamespace', 'References', 'Usage']

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <UsersIcon className="h-5 w-5 text-accent" /> 用户与角色
        </h1>
        <div className="flex items-center gap-2">
          <button onClick={load} className="flex items-center gap-1 rounded-lg border border-border px-3 py-1.5 text-xs text-text-secondary transition-colors hover:border-accent hover:text-accent">
            <RefreshCw className="h-3.5 w-3.5" /> 刷新
          </button>
          <button onClick={() => { setShowRoleEditor(true); setEditingRole({ name: '', permissions: [{ privilege: 'Select', resource: 'cluster', grantable: true }], is_builtin: false }) }}
            className="flex items-center gap-1 rounded-lg border border-border px-3 py-1.5 text-xs text-text-secondary transition-colors hover:border-accent hover:text-accent">
            <Shield className="h-3.5 w-3.5" /> 新建角色
          </button>
          <button onClick={() => setShowCreate(true)}
            className="flex items-center gap-1 rounded-lg bg-accent px-3 py-1.5 text-xs text-white transition-colors hover:bg-accent-hover">
            <Plus className="h-3.5 w-3.5" /> 创建用户
          </button>
        </div>
      </div>

      {error && <div className="flex items-center justify-between rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
        <span>{error}</span>
        <button onClick={() => setError('')} className="text-xs hover:opacity-70">✕</button>
      </div>}
      {notice && <div className="rounded-xl border border-success/30 bg-success/5 p-3 text-sm text-success">{notice}</div>}

      {loading ? (
        <div className="flex justify-center p-12"><Loader2 className="h-6 w-6 animate-spin text-accent" /></div>
      ) : (
        <section className="rounded-xl border border-border bg-bg-card">
          <table className="w-full text-left text-xs">
            <thead className="border-b border-border text-text-secondary">
              <tr>
                <th className="px-4 py-2.5">用户</th>
                <th className="px-4 py-2.5">类型</th>
                <th className="px-4 py-2.5">角色</th>
                <th className="px-4 py-2.5">租户</th>
                <th className="px-4 py-2.5">状态</th>
                <th className="px-4 py-2.5">凭证</th>
                <th className="px-4 py-2.5 text-right">操作</th>
              </tr>
            </thead>
            <tbody>
              {users.length === 0 && (
                <tr><td colSpan={7} className="px-4 py-8 text-center text-text-secondary">暂无用户——点"创建用户"建立第一个账号</td></tr>
              )}
              {users.map(u => (
                <tr key={u.user_id} className="border-b border-border/50 hover:bg-bg-secondary/30">
                  <td className="px-4 py-2.5 font-medium text-text-primary">{u.user_id}</td>
                  <td className="px-4 py-2.5 text-text-secondary">{u.kind === 'service' ? '服务' : '用户'}</td>
                  <td className="px-4 py-2.5">
                    <div className="flex flex-wrap gap-1">
                      {u.roles.length === 0 ? <span className="text-text-secondary">（无）</span> :
                        u.roles.map(r => (
                          <span key={r} className={`rounded px-1.5 py-0.5 text-[10px] ${r === 'super_admin' ? 'bg-danger/15 text-danger' : 'bg-accent/15 text-accent'}`}>{r}</span>
                        ))}
                    </div>
                  </td>
                  <td className="px-4 py-2.5 text-text-secondary">{u.tenant_id || '—'}</td>
                  <td className="px-4 py-2.5">
                    <span className={`rounded px-1.5 py-0.5 text-[10px] ${u.enabled ? 'bg-success/15 text-success' : 'bg-danger/15 text-danger'}`}>{u.enabled ? '启用' : '禁用'}</span>
                  </td>
                  <td className="px-4 py-2.5 text-text-secondary">{u.credentials}</td>
                  <td className="px-4 py-2.5 text-right">
                    <div className="flex justify-end gap-1.5 opacity-0 transition-opacity group-hover:opacity-100 hover:opacity-100 [&:hover]:opacity-100" style={{ opacity: 1 }}>
                      <button onClick={() => changeRoles(u)} className="rounded border border-border px-2 py-1 hover:border-accent hover:text-accent">角色</button>
                      <button onClick={() => toggleEnabled(u)} className="rounded border border-border px-2 py-1 hover:border-accent hover:text-accent">{u.enabled ? '禁用' : '启用'}</button>
                      <button onClick={() => openCredentials(u)} className="flex items-center gap-1 rounded border border-border px-2 py-1 hover:border-accent hover:text-accent">
                        <KeyRound className="h-3 w-3" /> 凭证
                      </button>
                      <button onClick={() => deleteUser(u)} className="rounded border border-danger/40 px-2 py-1 text-danger hover:bg-danger/10">删除</button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      )}

      <section className="rounded-xl border border-border bg-bg-card p-5">
        <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-text-primary">
          <Shield className="h-4 w-4 text-accent" /> 角色权限矩阵
        </h2>
        <div className="space-y-2">
          {roles.map(r => (
            <div key={r.name} className="flex items-center justify-between rounded-lg border border-border/60 px-3 py-2 text-xs">
              <div className="flex items-center gap-2">
                <span className="font-medium text-text-primary">{r.name}</span>
                {r.is_builtin && <span className="rounded bg-bg-secondary px-1.5 py-0.5 text-[10px] text-text-secondary">内置</span>}
                <span className="text-text-secondary">{r.permissions.length} 条权限</span>
                <span className="max-w-md truncate text-text-secondary">
                  {r.permissions.map(p => `${p.privilege}@${p.resource}`).join('，') || '（无）'}
                </span>
              </div>
              {!r.is_builtin && (
                <div className="flex gap-1.5">
                  <button onClick={() => { setShowRoleEditor(true); setEditingRole({ name: r.name, permissions: r.permissions.map(p => ({ ...p })), is_builtin: false }) }}
                    className="rounded border border-border px-2 py-1 hover:border-accent hover:text-accent">编辑</button>
                  <button onClick={() => deleteRole(r)} className="rounded border border-danger/40 px-2 py-1 text-danger hover:bg-danger/10">删除</button>
                </div>
              )}
            </div>
          ))}
        </div>
      </section>

      {/* 创建用户弹层 */}
      {showCreate && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4" onClick={() => setShowCreate(false)}>
          <div className="w-full max-w-md rounded-xl border border-border bg-bg-card p-5" onClick={e => e.stopPropagation()}>
            <h3 className="mb-4 text-sm font-semibold text-text-primary">创建用户</h3>
            <div className="space-y-3 text-xs">
              <div>
                <label className="mb-1 block text-text-secondary">用户 ID（[A-Za-z0-9_.-]，≤64）</label>
                <input value={newUserId} onChange={e => setNewUserId(e.target.value)} placeholder="alice"
                  className="w-full rounded-lg border border-border bg-bg-secondary px-3 py-2 text-text-primary outline-none focus:border-accent" />
              </div>
              <div>
                <label className="mb-1 block text-text-secondary">类型</label>
                <select value={newUserKind} onChange={e => setNewUserKind(e.target.value as 'user' | 'service')}
                  className="w-full rounded-lg border border-border bg-bg-secondary px-3 py-2 text-text-primary outline-none focus:border-accent">
                  <option value="user">用户（人）</option>
                  <option value="service">服务账号（机器）</option>
                </select>
              </div>
              <div>
                <label className="mb-1 block text-text-secondary">角色（可多选）</label>
                <div className="flex flex-wrap gap-1.5">
                  {roles.map(r => (
                    <button key={r.name}
                      onClick={() => setNewUserRoles(prev => prev.includes(r.name) ? prev.filter(x => x !== r.name) : [...prev, r.name])}
                      className={`rounded px-2 py-1 ${newUserRoles.includes(r.name) ? 'bg-accent text-white' : 'border border-border text-text-secondary hover:border-accent'}`}>
                      {r.name}
                    </button>
                  ))}
                </div>
              </div>
              <div>
                <label className="mb-1 block text-text-secondary">租户 ID（可选，行级安全用）</label>
                <input value={newTenantId} onChange={e => setNewTenantId(e.target.value)} placeholder="tenant-a"
                  className="w-full rounded-lg border border-border bg-bg-secondary px-3 py-2 text-text-primary outline-none focus:border-accent" />
              </div>
              <div className="flex justify-end gap-2 pt-2">
                <button onClick={() => setShowCreate(false)} className="rounded-lg border border-border px-3 py-1.5 text-text-secondary hover:border-accent">取消</button>
                <button onClick={createUser} disabled={busy || !newUserId.trim()}
                  className="rounded-lg bg-accent px-3 py-1.5 text-white hover:bg-accent-hover disabled:opacity-40">
                  {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : '创建'}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 凭证管理弹层 */}
      {credUser && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4" onClick={() => setCredUser(null)}>
          <div className="w-full max-w-lg rounded-xl border border-border bg-bg-card p-5" onClick={e => e.stopPropagation()}>
            <h3 className="mb-4 flex items-center gap-2 text-sm font-semibold text-text-primary">
              <KeyRound className="h-4 w-4 text-accent" /> {credUser.user_id} 的凭证
            </h3>

            {oneTimeKey && (
              <div className="mb-4 rounded-lg border border-warning/40 bg-warning/5 p-3 text-xs">
                <p className="mb-2 font-medium text-warning">API Key 已生成——仅此一次展示，请立即复制保存：</p>
                <div className="flex items-center gap-2">
                  <code className="flex-1 break-all rounded bg-bg-secondary px-2 py-1.5 text-text-primary">{oneTimeKey}</code>
                  <button onClick={copyKey} className="flex shrink-0 items-center gap-1 rounded border border-border px-2 py-1.5 hover:border-accent hover:text-accent">
                    {copied ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
                  </button>
                </div>
              </div>
            )}

            {credLoading ? (
              <div className="flex justify-center p-6"><Loader2 className="h-5 w-5 animate-spin text-accent" /></div>
            ) : (
              <table className="w-full text-left text-xs">
                <thead className="border-b border-border text-text-secondary">
                  <tr><th className="py-2">凭证</th><th className="py-2">类型</th><th className="py-2">过期</th><th className="py-2 text-right">操作</th></tr>
                </thead>
                <tbody>
                  {credentials.length === 0 && <tr><td colSpan={4} className="py-6 text-center text-text-secondary">暂无凭证</td></tr>}
                  {credentials.map(c => (
                    <tr key={c.cred_id} className="border-b border-border/50">
                      <td className="py-2 font-mono text-text-secondary">{c.cred_id.slice(0, 12)}…</td>
                      <td className="py-2">{c.kind === 'api_key' ? 'API Key' : '密码'}</td>
                      <td className="py-2 text-text-secondary">{c.expires_at === 0 ? '永不过期' : new Date(c.expires_at * 1000).toLocaleString()}</td>
                      <td className="py-2 text-right">
                        <button onClick={() => revokeCredential(c)} className="rounded border border-danger/40 px-2 py-1 text-danger hover:bg-danger/10">吊销</button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}

            <div className="mt-4 space-y-3 border-t border-border pt-4 text-xs">
              <div className="flex items-center gap-2">
                <button onClick={issueApiKey} disabled={busy}
                  className="rounded-lg bg-accent px-3 py-1.5 text-white hover:bg-accent-hover disabled:opacity-40">生成 API Key</button>
                <span className="text-text-secondary">客户端用 Authorization: Bearer &lt;key&gt; 调用</span>
              </div>
              <div className="flex items-center gap-2">
                <input type="password" value={newPassword} onChange={e => setNewPassword(e.target.value)} placeholder="设置密码（≥8 位）"
                  className="flex-1 rounded-lg border border-border bg-bg-secondary px-3 py-2 text-text-primary outline-none focus:border-accent" />
                <button onClick={setPassword} disabled={busy || newPassword.length < 8}
                  className="rounded-lg border border-border px-3 py-2 hover:border-accent hover:text-accent disabled:opacity-40">保存密码</button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 角色编辑弹层 */}
      {showRoleEditor && editingRole && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4" onClick={() => { setShowRoleEditor(false); setEditingRole(null) }}>
          <div className="max-h-[80vh] w-full max-w-lg overflow-y-auto rounded-xl border border-border bg-bg-card p-5" onClick={e => e.stopPropagation()}>
            <h3 className="mb-4 text-sm font-semibold text-text-primary">{editingRole.name ? `编辑角色：${editingRole.name}` : '新建角色'}</h3>
            <div className="space-y-3 text-xs">
              <div>
                <label className="mb-1 block text-text-secondary">角色名（[A-Za-z0-9_]）</label>
                <input value={editingRole.name} onChange={e => setEditingRole({ ...editingRole, name: e.target.value })}
                  disabled={roles.some(r => r.name === editingRole.name)}
                  className="w-full rounded-lg border border-border bg-bg-secondary px-3 py-2 text-text-primary outline-none focus:border-accent disabled:opacity-50" />
              </div>
              <div>
                <label className="mb-2 block text-text-secondary">权限列表</label>
                <div className="space-y-2">
                  {editingRole.permissions.map((p, i) => (
                    <div key={i} className="flex items-center gap-2">
                      <select value={p.privilege} onChange={e => { const np = [...editingRole.permissions]; np[i] = { ...p, privilege: e.target.value }; setEditingRole({ ...editingRole, permissions: np }) }}
                        className="flex-1 rounded border border-border bg-bg-secondary px-2 py-1.5 text-text-primary">
                        {PRIVILEGES.map(pr => <option key={pr} value={pr}>{pr}</option>)}
                      </select>
                      <input value={p.resource} onChange={e => { const np = [...editingRole.permissions]; np[i] = { ...p, resource: e.target.value }; setEditingRole({ ...editingRole, permissions: np }) }}
                        placeholder="cluster | table:t | pattern:t*"
                        className="flex-1 rounded border border-border bg-bg-secondary px-2 py-1.5 text-text-primary" />
                      <button onClick={() => setEditingRole({ ...editingRole, permissions: editingRole.permissions.filter((_, j) => j !== i) })}
                        className="rounded border border-danger/40 px-2 py-1 text-danger hover:bg-danger/10"><Trash2 className="h-3 w-3" /></button>
                    </div>
                  ))}
                </div>
                <button onClick={() => setEditingRole({ ...editingRole, permissions: [...editingRole.permissions, { privilege: 'Select', resource: 'cluster', grantable: true }] })}
                  className="mt-2 rounded border border-border px-2 py-1 text-text-secondary hover:border-accent hover:text-accent">+ 添加权限</button>
              </div>
              <div className="flex justify-end gap-2 pt-2">
                <button onClick={() => { setShowRoleEditor(false); setEditingRole(null) }} className="rounded-lg border border-border px-3 py-1.5 text-text-secondary hover:border-accent">取消</button>
                <button onClick={saveRole} disabled={busy || !editingRole.name.trim()}
                  className="rounded-lg bg-accent px-3 py-1.5 text-white hover:bg-accent-hover disabled:opacity-40">保存</button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
