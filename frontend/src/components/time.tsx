import { formatTime } from "@/lib/format"

export function Time({
  value,
  className,
}: {
  value: string
  className?: string
}) {
  const { text, title } = formatTime(value)
  return (
    <time dateTime={value} title={title} className={className}>
      {text}
    </time>
  )
}
