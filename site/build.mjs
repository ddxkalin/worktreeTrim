import { copyFile, mkdir } from "node:fs/promises";

const output = new URL("./dist/", import.meta.url);
await mkdir(output, { recursive: true });

const files = [
  ["index.html", "./index.html"],
  ["styles.css", "./styles.css"],
  ["copy.js", "./copy.js"],
  ["icon.svg", "../assets/icon/worktreetrim-small.svg"],
  ["monitor.png", "../docs/images/monitor.png"],
  ["review-stop.png", "../docs/images/review-stop.png"],
];

await Promise.all(files.map(([name, source]) =>
  copyFile(new URL(source, import.meta.url), new URL(name, output))
));
