import { accountViews } from "./accounts"
import { aiViews } from "./ai"
import { mediaViews } from "./media"
import { movementViews } from "./movement"
import { networkViews } from "./network"
import type { View } from "./parts"
import { placeViews } from "./places"
import { timeViews } from "./time"
import { vehicleViews } from "./vehicles"
import { webViews } from "./web"

/** The view of every kind of result (UI-012). A kind is the name of the adapter's result type. */
export const VIEWS: Record<string, View> = {
  ...accountViews,
  ...aiViews,
  ...mediaViews,
  ...movementViews,
  ...networkViews,
  ...placeViews,
  ...timeViews,
  ...vehicleViews,
  ...webViews,
}

/** The kinds each tool in the catalogue returns, or why its results need no view of their own: they
 * are listed by field name then. `kinds.test.ts` fails for a tool that isn't here. */
export const TOOLS: Record<string, string[] | { plain: string }> = {
  ai_columns: ["ColumnProposal"],
  ai_extract: ["ExtractionResult"],
  ai_geolocate: ["GeolocateRound", "GeolocateSession"],
  ai_investigate: ["CaseInvestigation"],
  ai_scene_change: ["SceneChange"],
  ai_suggest: ["PivotSuggestions"],
  ai_summary: ["CaseSummary"],
  browser_warmup: { plain: "It returns the name of the profile, nothing else" },
  capture_channel: ["ChannelPost", "FollowedChannel"],
  capture_onion: ["PageCaptureResult"],
  capture_page: ["PageCaptureResult", "ArchiveSubmission"],
  demo_echo: { plain: "A tool for tests" },
  demo_geolocate: { plain: "A tool for tests" },
  fact_google: ["FactCheckHit"],
  geo_adsb_archive: ["AircraftSeen"],
  geo_cdse: ["SentinelScene", "SentinelRender"],
  geo_chronolocate: ["Chronolocation"],
  geo_compare: ["SatelliteComparison"],
  geo_embed: ["OverheadLayer", "OverheadMatch"],
  geo_firms: ["FireDetection"],
  geo_gdelt: ["ConflictEvent"],
  geo_gfw: ["ShipActivity"],
  geo_nominatim: ["NominatimPlace"],
  geo_opensky: ["FlightTrack"],
  geo_overpass: ["OverpassHit"],
  geo_overture: ["OvertureHit"],
  geo_satellite_history: ["SentinelRender"],
  geo_streetlevel: ["StreetLevelImage"],
  geo_streetview: ["StreetView"],
  geo_suncalc: ["SunResult"],
  geo_terrain: ["Skyline"],
  geo_tiles: ["TileMosaic"],
  geo_weather: ["WeatherHistory"],
  inv_avatar: ["AccountAvatar"],
  inv_company: ["CompanyLookup", "CompanyRecord", "CompanyCandidate"],
  inv_email: ["EmailAccount"],
  inv_phone: ["PhoneNumber"],
  inv_plate: ["PlateLookup", "VehicleRecord"],
  inv_username: ["AccountHit"],
  media_c2pa: ["ContentCredentials"],
  media_crop: ["Crop"],
  media_forensics: ["ForensicCheck"],
  media_ingest: ["MediaItem"],
  media_keyframes: ["Keyframe"],
  media_metadata: ["MediaMetadata"],
  media_ocr: ["OcrText"],
  media_thumbs: ["Thumbnail"],
  media_transcribe: ["Transcript"],
  media_transcribe_language: ["Transcript"],
  media_watch: ["FrameSheet", "SoundPicture", "SoundClip"],
  revimg_google_lens: ["RevImgHit"],
  revimg_yandex: ["RevImgHit"],
  ti_ahmia: ["OnionHit"],
  ti_censys: ["HostReport"],
  ti_crtsh: ["CtSubdomain", "CtCertificate", "CtListing"],
  ti_dns: ["DnsRecord", "DnsRecordSet"],
  ti_hibp: ["BreachHit"],
  ti_ip_enrich: ["IpProfile"],
  ti_pdns_virustotal: ["PassiveDnsHit"],
  ti_rdap: ["RdapDomain"],
  ti_urlscan: ["WebsiteScan"],
  web_search: ["WebSearchHit", "WebPageText"],
}
