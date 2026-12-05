import type { IconName } from './components/icons'
import type { Key } from './i18n'

/** One shell navigation entry. */
export interface NavLink {
  path: string
  key: Key
  icon: IconName
  /** Only visible in advanced mode. */
  advanced?: boolean
  /** Stays out of the default navigation until it has something to show. */
  pendingOnly?: boolean
}

/**
 * The entries the shell shows.
 *
 * "Pending only" pages (the approval inbox for destructive OpenAPI calls) are
 * the single way such a call can ever be approved, so the route always stays
 * reachable from the banner and from chat links; but an always-empty page has
 * no business sitting second in a family navigation. It appears once something
 * is waiting, or when advanced mode is on.
 */
export function visibleNavLinks(links: NavLink[], advanced: boolean, pendingApprovals: number): NavLink[] {
  return links.filter(link => link.pendingOnly
    ? advanced || pendingApprovals > 0
    : !link.advanced || advanced)
}
