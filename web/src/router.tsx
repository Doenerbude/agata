import { createRootRoute, createRoute, createRouter, Link, Outlet, redirect, useParams } from '@tanstack/react-router'
import { Shell } from './components/shell.tsx'
import { linkClass, Page, PageTitle, Problem } from './components/ui.tsx'
import { instanceSearch, parseSearch, processSearch, stringifySearch, taskSearch } from './lib/search.ts'
import { HomePage } from './routes/home.tsx'
import { InstancePage } from './routes/instance.tsx'
import { InstancesPage } from './routes/instances.tsx'
import { ProblemsPage } from './routes/problems.tsx'
import { ProcessPage } from './routes/process.tsx'
import { ProcessesPage } from './routes/processes.tsx'
import { NoTask, TaskPage } from './routes/task.tsx'
import { TasksPage } from './routes/tasks.tsx'

const rootRoute = createRootRoute({ component: () => <Shell><Outlet /></Shell> })
const operateRoute = createRoute({ getParentRoute: () => rootRoute, path: '/operate' })
// The list and its filters stay while a task is open beside it.
const tasksRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/tasks',
  validateSearch: taskSearch,
  component: function Tasks() {
    const { id } = useParams({ strict: false })
    return <TasksPage search={taskSearch(tasksRoute.useSearch())} open={id}><Outlet /></TasksPage>
  },
})

const homeRoute = createRoute({ getParentRoute: () => rootRoute, path: '/', component: HomePage })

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
  validateSearch: processSearch,
  component: function Process() {
    const { id } = processRoute.useParams()
    return <ProcessPage key={id} id={id} search={processSearch(processRoute.useSearch())} />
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
const tasksIndex = createRoute({ getParentRoute: () => tasksRoute, path: '/', component: NoTask })
const taskRoute = createRoute({
  getParentRoute: () => tasksRoute,
  path: '/$id',
  component: function Task() {
    const { id } = taskRoute.useParams()
    return <TaskPage key={id} id={id} search={taskSearch(tasksRoute.useSearch())} />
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
