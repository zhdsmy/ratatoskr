// Every tab in dark and light at 1000 px and 420 px.
const TABS = ["overview", "rules", "apps", "channels", "settings", "diagnostics"];

export default async function shots(capture) {
  for (const tab of TABS) {
    for (const mode of ["dark", "light"]) {
      for (const width of [1000, 420]) {
        await capture(`${tab}-${mode}-${width}`, { tab, mode, width });
      }
    }
  }
}
