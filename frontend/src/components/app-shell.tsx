import type * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { Link, useMatchRoute, useNavigate } from "@tanstack/react-router"
import {
  ActivityIcon,
  BellIcon,
  CommandIcon,
  FolderIcon,
  InboxIcon,
  LogOutIcon,
  MapIcon,
  SearchIcon,
  SettingsIcon,
  TableIcon,
  SquareTerminalIcon,
} from "lucide-react"

import { logoutMutation } from "@/api/gen/@tanstack/react-query.gen"

import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarProvider,
  SidebarTrigger,
} from "@/components/ui/sidebar"
import { CommandPaletteProvider } from "@/features/command-palette/command-palette"
import { EvidencePanel } from "@/features/evidence/evidence-panel"
import { useWaitingNotifications } from "@/features/inbox/notifications"
import { useInbox } from "@/features/inbox/use-inbox"
import { useActivity } from "@/features/inbox/visit"
import { PageTitle } from "./page-title"

// The rail from docs/12-ui-design.md §2.
const NAV = [
  { to: "/cases", label: "Cases", icon: FolderIcon },
  { to: "/explore", label: "Explorer", icon: TableIcon },
  { to: "/search", label: "Search", icon: SearchIcon },
  { to: "/map", label: "Map", icon: MapIcon },
  { to: "/monitors", label: "Monitors", icon: BellIcon },
  { to: "/adapters", label: "Adapter health", icon: ActivityIcon },
  { to: "/code", label: "Code", icon: SquareTerminalIcon },
] as const

/**
 * The browser tab's icon with a light that looks around now and then, or that icon itself for
 * people who asked for less motion: a media query inside the picture isn't followed. The name is
 * always beside it or on its link.
 */
export function Logo({ className = "size-8" }: { className?: string }) {
  return (
    <picture className="contents">
      <source media="(prefers-reduced-motion: reduce)" srcSet="/favicon.svg" />
      <img src="/logo.svg" alt="" className={`shrink-0 ${className}`} />
    </picture>
  )
}

const SHORTCUT = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘K" : "Ctrl+K"

export function AppShell({ children }: { children: React.ReactNode }) {
  return (
    <CommandPaletteProvider>
      {(openPalette) => <Shell openPalette={openPalette}>{children}</Shell>}
    </CommandPaletteProvider>
  )
}

function Shell({
  openPalette,
  children,
}: {
  openPalette: () => void
  children: React.ReactNode
}) {
  const matchRoute = useMatchRoute()
  const { inbox } = useInbox()
  const waiting = inbox?.total ?? 0
  useActivity()
  useWaitingNotifications(inbox?.waiting, waiting)

  return (
    <SidebarProvider
      defaultOpen={false}
      style={{ "--sidebar-width-icon": "4rem" } as React.CSSProperties}
    >
      <PageTitle waiting={waiting} />
      <Sidebar collapsible="icon">
        <SidebarHeader className="items-center py-5">
          <Link to="/" aria-label="Heimdall home" className="rounded-lg">
            <Logo className="size-10" />
          </Link>
        </SidebarHeader>
        <SidebarContent className="px-2 pt-1.5">
          <SidebarMenu className="items-center gap-1.5">
            <SidebarMenuItem>
              <SidebarMenuButton
                tooltip="Waiting for you"
                isActive={Boolean(matchRoute({ to: "/" }))}
                render={
                  <Link
                    to="/"
                    aria-label={
                      waiting
                        ? `Waiting for you, ${waiting} ${waiting === 1 ? "item" : "items"}`
                        : "Waiting for you"
                    }
                  />
                }
              >
                <InboxIcon />
                <span>Waiting for you</span>
              </SidebarMenuButton>
              {waiting ? <WaitingCount count={waiting} /> : null}
            </SidebarMenuItem>
            {NAV.map(({ to, label, icon: Icon }) => (
              <SidebarMenuItem key={to}>
                <SidebarMenuButton
                  tooltip={label}
                  isActive={Boolean(matchRoute({ to, fuzzy: true }))}
                  render={<Link to={to} />}
                >
                  <Icon />
                  <span>{label}</span>
                </SidebarMenuButton>
              </SidebarMenuItem>
            ))}
            <SidebarMenuItem>
              <SidebarMenuButton
                tooltip={`Command palette (${SHORTCUT})`}
                aria-keyshortcuts="Meta+K Control+K"
                onClick={openPalette}
              >
                <CommandIcon />
                <span>Command palette</span>
              </SidebarMenuButton>
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarContent>
        <SidebarFooter className="items-center px-2 pb-5">
          <SidebarMenu className="items-center">
            <SidebarMenuItem>
              <SignOutButton />
            </SidebarMenuItem>
            <SidebarMenuItem>
              <SidebarMenuButton
                tooltip="Settings"
                isActive={Boolean(matchRoute({ to: "/settings" }))}
                render={<Link to="/settings" />}
              >
                <SettingsIcon />
                <span>Settings</span>
              </SidebarMenuButton>
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarFooter>
      </Sidebar>
      <SidebarInset className="min-w-0 bg-background">
        <div className="flex items-center gap-2 border-b bg-card px-4 py-2 md:hidden">
          <SidebarTrigger aria-label="Open navigation" />
          <span className="font-semibold">Heimdall</span>
        </div>
        {children}
      </SidebarInset>
      <EvidencePanel />
    </SidebarProvider>
  )
}

/** The link beside it says the number to a screen reader. */
function WaitingCount({ count }: { count: number }) {
  return (
    <span
      aria-hidden="true"
      data-testid="waiting-count"
      className="pointer-events-none absolute -top-1.5 -right-1 flex h-4.5 min-w-4.5 items-center justify-center rounded-full bg-warning px-1 text-xs font-bold text-warning-foreground tabular-nums"
    >
      {count > 99 ? "99+" : count}
    </span>
  )
}

function SignOutButton() {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const logout = useMutation({
    ...logoutMutation(),
    onSettled: () => {
      queryClient.clear()
      void navigate({ to: "/login" })
    },
  })
  return (
    <SidebarMenuButton
      tooltip="Sign out"
      disabled={logout.isPending}
      onClick={() => logout.mutate({})}
    >
      <LogOutIcon />
      <span>Sign out</span>
    </SidebarMenuButton>
  )
}
