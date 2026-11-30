import {
  DiscordIcon,
  Facebook02Icon,
  GameController01Icon,
  InstagramIcon,
  NewTwitterIcon,
  PlayIcon,
  RedditIcon,
  SnapchatIcon,
  SpotifyIcon,
  TiktokIcon,
  TwitchIcon,
  WhatsappIcon,
  YoutubeIcon,
} from "@hugeicons/core-free-icons";
import type { DnsServiceDefinition } from "@/api/types";

type Icon = typeof YoutubeIcon;

export interface ServicePreset {
  icon: Icon;
  /** The catalog definition saved when the service is first blocked. Ordinary data, nothing special. */
  definition: DnsServiceDefinition;
}

const SOURCE = "Vantyr suggestion";
const EVIDENCE =
  "Main website domain only. Not verified or complete: apps and other domains may still work.";

function preset(id: string, label: string, icon: Icon, suffixes: string[]): ServicePreset {
  return {
    icon,
    definition: {
      id,
      label,
      // Version 2 marks this narrower snapshot; an existing definition with the same id is never touched.
      version: "2",
      domains: suffixes.map((value) => ({ type: "suffix", value })),
      source: SOURCE,
      evidence: EVIDENCE,
      license: null,
    },
  };
}

/**
 * A starting point so nobody has to look up domains: each service's main website only, with its
 * subdomains. Shared CDN and API domains are left out on purpose (some are used by unrelated services),
 * so this is not whole-app blocking. Saved as normal catalog entries, editable afterwards.
 */
export const SERVICE_PRESETS: readonly ServicePreset[] = [
  preset("youtube", "YouTube", YoutubeIcon, ["youtube.com"]),
  preset("tiktok", "TikTok", TiktokIcon, ["tiktok.com"]),
  preset("instagram", "Instagram", InstagramIcon, ["instagram.com"]),
  preset("facebook", "Facebook", Facebook02Icon, ["facebook.com"]),
  preset("snapchat", "Snapchat", SnapchatIcon, ["snapchat.com"]),
  preset("x", "X (Twitter)", NewTwitterIcon, ["x.com", "twitter.com"]),
  preset("reddit", "Reddit", RedditIcon, ["reddit.com"]),
  preset("discord", "Discord", DiscordIcon, ["discord.com"]),
  preset("twitch", "Twitch", TwitchIcon, ["twitch.tv"]),
  preset("netflix", "Netflix", PlayIcon, ["netflix.com"]),
  preset("spotify", "Spotify", SpotifyIcon, ["spotify.com"]),
  preset("whatsapp", "WhatsApp", WhatsappIcon, ["whatsapp.com"]),
  preset("roblox", "Roblox", GameController01Icon, ["roblox.com"]),
];
