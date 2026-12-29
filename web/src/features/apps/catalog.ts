import type { CapabilitiesResponse, PageSpec } from '../../shared/contracts'
import type { UiLocale } from '../../shared/i18n'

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
