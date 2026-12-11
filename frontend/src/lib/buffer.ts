// Buffer helpers shared outside the Buffer view, so importing them doesn't
// pull the (lazily loaded) view into the main bundle.

const SERVICE_NAMES: Record<string, string> = {
  twitter: "X",
  linkedin: "LinkedIn",
  googlebusiness: "Google Business",
  startPage: "Start Page",
  tiktok: "TikTok",
  youtube: "YouTube",
  whatsapp: "WhatsApp",
};
export const serviceName = (s: string) => SERVICE_NAMES[s] ?? (s ? s[0].toUpperCase() + s.slice(1) : "");
