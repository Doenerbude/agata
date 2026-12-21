export function Placeholder({ title }: { title: string }) {
  return (
    <section>
      <h1 className="text-2xl font-semibold">{title}</h1>
      <p className="mt-2 text-zinc-500">Coming in a later milestone (see docs/03-architecture.md §12).</p>
    </section>
  )
}
