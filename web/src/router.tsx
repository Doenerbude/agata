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
    <div className="min-h-screen bg-ground text-ink">
      <header className="flex h-10 items-stretch gap-6 bg-nav px-4 text-on-nav">
        <Link to="/" className="flex items-center text-heading font-bold focus-visible:-outline-offset-2 focus-visible:outline-on-nav">Agata</Link>
        <nav className="flex">
          {areas.map((a) => (
            <Link
              key={a.path}
              to={a.path}
              className="flex items-center border-b-3 border-transparent px-3 text-body hover:underline focus-visible:-outline-offset-2 focus-visible:outline-on-nav"
              activeProps={{ className: 'font-semibold !border-on-nav' }}
            >
              {a.label}
            </Link>
          ))}
        </nav>
      </header>
      <main className="p-4">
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
