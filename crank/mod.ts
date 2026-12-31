/**
 * Releases of apps that cram packs into one file, and a way to fetch them.
 *
 * @module
 */
import { define, nix, sh, ui, z, type Tools } from "jsr:@slopkit/crank@^0.1";

/**
 * Puts a released app into a folder and gives its path. `version` is a version
 * or a channel, such as `stable`.
 */
export async function fetched({ $, attempt }: Pick<Tools, "$" | "attempt">, o: { readonly app: string; readonly domain: string; readonly version: string; readonly folder: string }): Promise<string> {
  const what = /^\d/.test(o.version) ? "versions" : "channels", to = `${o.folder}/${o.app}`;
  const { code, out } = await attempt`curl --fail --silent --show-error --location ${`https://${o.domain}/.well-known/cram/${what}/${o.version}`}`;
  if (code !== 0 || !out.startsWith("https://")) throw new Error(`${o.domain} has no ${o.app} ${o.version}`);
  await $`mkdir -p ${o.folder} && curl --fail --silent --show-error --location --output ${to} ${out} && chmod +x ${to}`;
  return $`realpath ${to}`;
}

/** Builds an app at its release tag, publishes it in Pile and moves the channel. */
export const release = define({
  name: "@slopkit/cram/release",
  about: "Builds an app, publishes it and moves its channel",
  inputs: {
    app: z.string().min(1).describe("Its name in cram.toml"),
    url: z.url({ protocol: /^https$/ }).describe("Where people find it"),
    config: z.string().default("cram.toml"),
    channel: z.string().default("stable"),
    cram: z.string().default("main").describe("Tag, branch or commit of cram that builds it"),
  },
  needs: { key: "agreed code" },
  run: ({ app, config, channel, cram }, use) => sh`export CRAM_SRC="$(mktemp -d)/cram"
git clone --quiet "$PILE_URL/$PILE_ORG/cram.git" "$CRAM_SRC"
git -C "$CRAM_SRC" -c advice.detachedHead=false checkout --quiet ${cram}
CRAM_SIGN_KEY_VAR=CRAM_KEY_NOW CRAM_KEY_NOW=${use.key} CRAM_APP=${app} CRAM_CONFIG=${config} CRAM_CI_CHANNEL=${channel} bash "$CRAM_SRC/templates/release/scripts/pile-release.sh"`,
  url: ({ url }) => url as `https://${string}`,
  // A second release that starts now could move the channel back.
  options: ({ app }) => ({ in: nix("bash"), timeout: "1h", machine: { has: ["nix-build"] }, reads: ["cram"], alone: `cram release ${app}` }),
  views: {
    setup: (f) => ui.stack(ui.input("App", f.app), ui.input("Address", f.url), ui.input("Channel", f.channel), ui.input("Manifest", f.config), ui.input("Version of cram", f.cram)),
    status: () => ui.text("Builds the app, publishes it and moves its channel"),
  },
});
