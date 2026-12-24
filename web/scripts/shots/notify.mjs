// The notifications and the settings.
export default async function shots(capture) {
  await capture("channel-editor-dark-1000", {
    tab: "channels",
    after: (page) => page.getByRole("button", { name: "编辑" }).first().click(),
  });
  await capture("settings-en-light-1000", { lang: "en", mode: "light", tab: "settings" });
  await capture("channels-en-dark-1000", { lang: "en", tab: "channels" });
}
