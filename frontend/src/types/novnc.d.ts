// The parts of noVNC's RFB client the live view uses (https://github.com/novnc/noVNC/blob/master/docs/API.md).
declare module "@novnc/novnc" {
  export default class RFB extends EventTarget {
    constructor(
      target: HTMLElement,
      url: string,
      options?: { wsProtocols?: string[]; shared?: boolean }
    )
    scaleViewport: boolean
    resizeSession: boolean
    background: string
    disconnect(): void
    focus(): void
  }
}
