// A controllable EventSource for tests (jsdom has none).
type Listener = (event: MessageEvent<string>) => void

export class FakeEventSource {
  static instances: FakeEventSource[] = []
  readonly url: string
  closed = false
  private listeners: Record<string, Listener[]> = {}

  constructor(url: string) {
    this.url = url
    FakeEventSource.instances.push(this)
  }

  addEventListener(type: string, listener: Listener) {
    ;(this.listeners[type] ??= []).push(listener)
  }

  close() {
    this.closed = true
  }

  /** Deliver one server event (07 §4 shape). */
  emit(data: Record<string, unknown>) {
    for (const listener of this.listeners.run_event ?? []) {
      listener(new MessageEvent("run_event", { data: JSON.stringify(data) }))
    }
  }

  static latest(): FakeEventSource {
    const source = FakeEventSource.instances.at(-1)
    if (!source) throw new Error("no EventSource was opened")
    return source
  }
}
