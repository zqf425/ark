import type { CapabilitiesResponse, PageSpec } from '../../shared/contracts'
import type { MessageKey, UiLocale } from '../../shared/i18n'

export const permissionNames: ReadonlyMap<string, MessageKey> = new Map([
  ['agent.run', 'apps.perm.agent'],
  ['code.session', 'apps.perm.code'],
  ['network.readPublicSources', 'apps.perm.sources'],
  ['storage.private', 'apps.perm.storage'],
  ['files.export', 'apps.perm.files'],
  ['clipboard.write', 'apps.perm.clipboard']
])

/** Only registered local page bundles can enter the app host. */
export function appPages(data: CapabilitiesResponse | null): PageSpec[] {
  if (!data) return []
  return data.catalog.pages.filter((page) =>
    page.placement !== 'hidden' && page.route.startsWith('/apps/') &&
    !!page.bundle && !/^([a-z]+:|[\/\\])/i.test(page.bundle) && !page.bundle.split('/').includes('..') &&
    page.required_caps.every((capability) => data.capabilities.includes(capability))
  )
}

export function pageTitle(page: PageSpec, locale: UiLocale): string {
  return (locale === 'en-US' && page.title_en) || page.title || page.id
}
