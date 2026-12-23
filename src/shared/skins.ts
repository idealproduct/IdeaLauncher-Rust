export type SkinVariant = "classic" | "slim";
export interface Cape {
  id: string;
  name: string;
  active: boolean;
  image?: string;
}
export interface SkinProfile {
  accountId: string;
  username: string;
  variant: SkinVariant;
  texture?: string;
  image?: string;
  capes: Cape[];
}
export type CapeChoice =
  | { mode: "keep" }
  | { mode: "hide" }
  | { mode: "show"; id: string; name: string };
export interface Look {
  id: string;
  name: string;
  variant: SkinVariant;
  cape: CapeChoice;
  /** Texture id of the skin on Mojang's servers, once known. */
  texture?: string;
  createdAt: number;
  image?: string;
}
export interface ApplyResult {
  profile: SkinProfile;
  savedPrevious?: string;
  capeError?: string;
}
