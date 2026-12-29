import { createRootRoute, createRoute, createRouter, Link, Outlet, redirect } from '@tanstack/react-router'
import { Shell } from './components/shell.tsx'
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

const rootRoute = createRootRoute({ component: () => <Shell><Outlet /></Shell> })
const operateRoute = createRoute({ getParentRoute: () => rootRoute, path: '/operate' })
const tasksRoute = createRoute({ getParentRoute: () => rootRoute, path: '/tasks' })

const homeRoute = createRoute({ getParentRoute: () => rootRoute, path: '/', component: () => <Page><HomePage /></Page> })

const operateIndex = createRoute({
  getParentRoute: () => operateRoute,
  path: '/',
  beforeLoad: () => {
    throw redirect({ to: '/operate/processes', replace: true })
  },
})
const processesRoute = createRoute({ getParentRoute: () => operateRoute, path: '/processes', component: () => <Page><ProcessesPage /></Page> })
const processRoute = createRoute({
  getParentRoute: () => operateRoute,
  path: '/processes/$id',
  component: function Process() {
    const { id } = processRoute.useParams()
    return <Page><ProcessPage key={id} id={id} /></Page>
  },
})
// `useSearch` also has the parameters that `validateSearch` left out, so the pages check them again.
const instancesRoute = createRoute({
  getParentRoute: () => operateRoute,
  path: '/instances',
  validateSearch: instanceSearch,
  component: function Instances() {
    return <Page><InstancesPage search={instanceSearch(instancesRoute.useSearch())} /></Page>
  },
})
const problemsRoute = createRoute({ getParentRoute: () => operateRoute, path: '/problems', component: () => <Page><ProblemsPage /></Page> })
const instanceRoute = createRoute({
  getParentRoute: () => operateRoute,
  path: '/instances/$id',
  component: function Instance() {
    const { id } = instanceRoute.useParams()
    return <Page><InstancePage key={id} id={id} /></Page>
  },
})
const tasksIndex = createRoute({
  getParentRoute: () => tasksRoute,
  path: '/',
  validateSearch: taskSearch,
  component: function Tasks() {
    return <Page><TasksPage search={taskSearch(tasksIndex.useSearch())} /></Page>
  },
})
const taskRoute = createRoute({
  getParentRoute: () => tasksRoute,
  path: '/$id',
  component: function Task() {
    const { id } = taskRoute.useParams()
    return <Page><TaskPage key={id} id={id} /></Page>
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
