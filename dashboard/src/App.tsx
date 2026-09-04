import { BrowserRouter, Routes, Route } from 'react-router-dom'
import { QueryClientProvider } from '@tanstack/react-query'
import { queryClient } from './lib/queryCache'
import Sidebar from './components/Sidebar'
import Overview from './pages/Overview'
import Tables from './pages/Tables'
import Browser from './pages/Browser'
import QueryEditor from './pages/QueryEditor'
import VectorSearch from './pages/VectorSearch'
import GraphBrowser from './pages/GraphBrowser'
import Memory from './pages/Memory'
import Gpu from './pages/Gpu'
import Crypto from './pages/Crypto'
import Config from './pages/Config'
import Copilot from './pages/Copilot'
import Settings from './pages/Settings'
import BackupRestore from './pages/BackupRestore'
import Transact from './pages/Transact'
import EmbedPlayground from './pages/EmbedPlayground'
import VectorIndex from './pages/VectorIndex'
import Watch from './pages/Watch'
import GraphAdvanced from './pages/GraphAdvanced'
import Views from './pages/Views'
import VectorTools from './pages/VectorTools'
import BulkImport from './pages/BulkImport'
import DataImport from './pages/DataImport'
import ExternalSources from './pages/ExternalSources'
import DataIntegration from './pages/DataIntegration'
import MigrationTasks from './pages/MigrationTasks'
import MigrationVerify from './pages/MigrationVerify'
import MigrationSchedules from './pages/MigrationSchedules'
import MigrationVersions from './pages/MigrationVersions'
import Columnar from './pages/Columnar'
import AuditLog from './pages/AuditLog'
import PerformanceTuning from './pages/PerformanceTuning'
import Cluster from './pages/Cluster'
import StorageTier from './pages/StorageTier'
import Users from './pages/Users'
import SlowQueries from './pages/SlowQueries'
import EntityRelations from './pages/EntityRelations'
import TesthubOverview from './pages/TesthubOverview'
import TesthubTrends from './pages/TesthubTrends'
import TesthubRunDetail from './pages/TesthubRunDetail'
import TesthubBaselines from './pages/TesthubBaselines'
import TesthubFailures from './pages/TesthubFailures'

export default function App() {
  return (
    <QueryClientProvider client={queryClient}>
      <BrowserRouter>
        <div className="flex h-screen overflow-hidden bg-bg-base">
          <Sidebar />
          <main className="flex-1 overflow-y-auto p-6">
            <Routes>
              <Route path="/" element={<Overview />} />
              <Route path="/tables" element={<Tables />} />
              <Route path="/browser" element={<Browser />} />
              <Route path="/query" element={<QueryEditor />} />
              <Route path="/vector" element={<VectorSearch />} />
              <Route path="/graph" element={<GraphBrowser />} />
              <Route path="/memory" element={<Memory />} />
              <Route path="/gpu" element={<Gpu />} />
              <Route path="/crypto" element={<Crypto />} />
              <Route path="/config" element={<Config />} />
              <Route path="/settings" element={<Settings />} />
              <Route path="/copilot" element={<Copilot />} />
              <Route path="/backup" element={<BackupRestore />} />
              <Route path="/transact" element={<Transact />} />
              <Route path="/embed" element={<EmbedPlayground />} />
              <Route path="/vector-index" element={<VectorIndex />} />
              <Route path="/watch" element={<Watch />} />
              <Route path="/graph-advanced" element={<GraphAdvanced />} />
              <Route path="/views" element={<Views />} />
              <Route path="/vector-tools" element={<VectorTools />} />
              <Route path="/bulk-import" element={<BulkImport />} />
              <Route path="/data-import" element={<DataImport />} />
              <Route path="/external-sources" element={<ExternalSources />} />
              <Route path="/data-integration" element={<DataIntegration />} />
              <Route path="/migration-tasks" element={<MigrationTasks />} />
              <Route path="/migration-verify" element={<MigrationVerify />} />
              <Route path="/migration-schedules" element={<MigrationSchedules />} />
              <Route path="/migration-versions" element={<MigrationVersions />} />
              <Route path="/columnar" element={<Columnar />} />
              <Route path="/audit-log" element={<AuditLog />} />
              <Route path="/cluster" element={<Cluster />} />
              <Route path="/performance" element={<PerformanceTuning />} />
              <Route path="/storage-tier" element={<StorageTier />} />
              <Route path="/users" element={<Users />} />
              <Route path="/slow-queries" element={<SlowQueries />} />
              <Route path="/entity-relations" element={<EntityRelations />} />
              <Route path="/testhub" element={<TesthubOverview />} />
              <Route path="/testhub/trends" element={<TesthubTrends />} />
              <Route path="/testhub/run/:id" element={<TesthubRunDetail />} />
              <Route path="/testhub/baselines" element={<TesthubBaselines />} />
              <Route path="/testhub/failures" element={<TesthubFailures />} />
            </Routes>
          </main>
        </div>
      </BrowserRouter>
    </QueryClientProvider>
  )
}