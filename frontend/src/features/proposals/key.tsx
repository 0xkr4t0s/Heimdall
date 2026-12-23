/** The key that does the same as the button it is on; for the eye, since the button names it too. */
export function Key({ name }: { name: string }) {
  return (
    <kbd
      aria-hidden="true"
      className="rounded border border-current px-1 font-mono text-xs opacity-75"
    >
      {name}
    </kbd>
  )
}
