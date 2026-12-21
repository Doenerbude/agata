import { createRootRoute, createRoute, createRouter, Link, Outlet } from '@tanstack/react-router'
import { HomePage } from './routes/home.tsx'
import { Placeholder } from './routes/placeholder.tsx'

const areas = [
  { path: '/operate', label: 'Operate' },
  { path: '/tasks', label: 'Tasks' },
  { path: '/decisions', label: 'Decisions' },
  { path: '/admin', label: 'Admin' },
] as const

const rootRoute = createRootRoute({
  component: () => (
    <div className="min-h-screen bg-zinc-50 text-zinc-900 dark:bg-zinc-950 dark:text-zinc-100">
      <header className="flex items-center gap-6 border-b border-zinc-200 px-6 py-3 dark:border-zinc-800">
        <Link to="/" className="text-lg font-semibold tracking-tight">Agata</Link>
        <nav className="flex gap-4 text-sm">
          {areas.map((a) => (
            <Link
              key={a.path}
              to={a.path}
              className="text-zinc-500 hover:text-zinc-900 dark:hover:text-zinc-100"
              activeProps={{ className: 'font-medium !text-zinc-900 dark:!text-zinc-100' }}
            >
              {a.label}
            </Link>
          ))}
        </nav>
      </header>
      <main className="p-6">
        <Outlet />
      </main>
    </div>
  ),
})

const homeRoute = createRoute({ getParentRoute: () => rootRoute, path: '/', component: HomePage })

const areaRoutes = areas.map((a) =>
  createRoute({
    getParentRoute: () => rootRoute,
    path: a.path,
    component: () => <Placeholder title={a.label} />,
  }),
)

export const router = createRouter({ routeTree: rootRoute.addChildren([homeRoute, ...areaRoutes]) })

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router
  }
}
