import { fuzzyFilter, preparePath, type FuzzyPath } from "./fuzzy";

const index: FuzzyPath[] = [];
self.onmessage = ({ data }: MessageEvent<string[] | string>) => {
  if (typeof data === "string") {
    self.postMessage(fuzzyFilter(index, data));
  } else {
    for (const path of data) index.push(preparePath(path));
  }
};
