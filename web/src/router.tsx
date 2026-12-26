import { createRootRoute, createRoute, createRouter, Link, Outlet, redirect } from '@tanstack/react-router'
import { linkClass, Page, PageTitle, Problem } from './components/ui.tsx'
import { instanceSearch, parseSearch, stringifySearch, taskSearch } from './lib/search.ts'
import { HomePage } from './routes/home.tsx'
import { InstancePage } from './routes/instance.tsx'
import { InstancesPage } from './routes/instances.tsx'
import { ProblemsPage } from './routes/problems.tsx'
import { ProcessPage } from './routes/process.tsx'
import { ProcessesPage } from './routes/processes.tsx'
import { TaskPage } from './routes/task.tsx'
import { TasksPage } from './routes/tasks.tsx'

const navLink = 'flex items-center border-b-3 border-transparent px-3 text-body hover:underline focus-visible:-outline-offset-2 focus-visible:outline-on-nav'

const rootRoute = createRootRoute({
  component: () => (
    <div className="min-h-screen bg-ground text-ink">
      <a href="#content" className="sr-only focus:not-sr-only">Skip to the content</a>
      <header className="flex h-10 items-stretch gap-2 bg-nav px-4 text-on-nav sm:gap-6">
        <Link to="/" className="flex items-center text-heading font-bold focus-visible:-outline-offset-2 focus-visible:outline-on-nav">Agata</Link>
        <nav aria-label="Areas" className="flex">
          <Link to="/operate" className={navLink} activeProps={{ className: 'font-semibold !border-on-nav' }}>Operate</Link>
          <Link to="/tasks" className={navLink} activeProps={{ className: 'font-semibold !border-on-nav' }}>Tasks</Link>
        </nav>
      </header>
      <main id="content" tabIndex={-1} className="outline-none"><Outlet /></main>
    </div>
  ),
})

const tab = 'flex items-center border-b-2 border-transparent hover:underline focus-visible:-outline-offset-2'
const activeTab = { className: 'font-semibold !border-action' }

const operateRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/operate',
  component: () => (
    <div data-density="compact">
      <nav aria-label="Operate" className="flex h-9 gap-4 border-b border-line bg-surface px-4">
        <Link to="/operate/processes" className={tab} activeProps={activeTab}>Processes</Link>
        <Link to="/operate/instances" className={tab} activeProps={activeTab}>Instances</Link>
        <Link to="/operate/problems" className={tab} activeProps={activeTab}>Problems</Link>
      </nav>
      <Page><Outlet /></Page>
    </div>
  ),
})

const tasksRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/tasks',
  component: () => <div data-density="comfortable" className="text-reading"><Page><Outlet /></Page></div>,
})

const homeRoute = createRoute({ getParentRoute: () => rootRoute, path: '/', component: () => <Page><HomePage /></Page> })

const operateIndex = createRoute({
  getParentRoute: () => operateRoute,
  path: '/',
  beforeLoad: () => {
    throw redirect({ to: '/operate/processes', replace: true })
  },
})
const processesRoute = createRoute({ getParentRoute: () => operateRoute, path: '/processes', component: ProcessesPage })
const processRoute = createRoute({
  getParentRoute: () => operateRoute,
  path: '/processes/$id',
  component: function Process() {
    const { id } = processRoute.useParams()
    return <ProcessPage key={id} id={id} />
  },
})
// `useSearch` also has the parameters that `validateSearch` left out, so the pages check them again.
const instancesRoute = createRoute({
  getParentRoute: () => operateRoute,
  path: '/instances',
  validateSearch: instanceSearch,
  component: function Instances() {
    return <InstancesPage search={instanceSearch(instancesRoute.useSearch())} />
  },
})
const problemsRoute = createRoute({ getParentRoute: () => operateRoute, path: '/problems', component: ProblemsPage })
const instanceRoute = createRoute({
  getParentRoute: () => operateRoute,
  path: '/instances/$id',
  component: function Instance() {
    const { id } = instanceRoute.useParams()
    return <InstancePage key={id} id={id} />
  },
})
const tasksIndex = createRoute({
  getParentRoute: () => tasksRoute,
  path: '/',
  validateSearch: taskSearch,
  component: function Tasks() {
    return <TasksPage search={taskSearch(tasksIndex.useSearch())} />
  },
})
const taskRoute = createRoute({
  getParentRoute: () => tasksRoute,
  path: '/$id',
  component: function Task() {
    const { id } = taskRoute.useParams()
    return <TaskPage key={id} id={id} />
  },
})

export const router = createRouter({
  routeTree: rootRoute.addChildren([
    homeRoute,
    operateRoute.addChildren([operateIndex, processesRoute, processRoute, instancesRoute, instanceRoute, problemsRoute]),
    tasksRoute.addChildren([tasksIndex, taskRoute]),
  ]),
  parseSearch,
  stringifySearch,
  defaultErrorComponent: ({ error }) => <Page><Problem error={error} /></Page>,
  defaultNotFoundComponent: () => (
    <Page>
      <PageTitle title="This page does not exist" />
      <p>Check the address, or go to the <Link to="/" className={linkClass}>start page</Link>.</p>
    </Page>
  ),
})

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router
  }
}
