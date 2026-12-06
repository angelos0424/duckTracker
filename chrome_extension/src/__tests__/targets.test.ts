import { act } from "react";
import { createRoot } from "react-dom/client";
import { createElement } from "react";
import { Observer, ElementTypes, FromType } from "../services/Observer";
import { TrackToolbar } from "../component/TrackToolbar";

test("video and playlist toolbar clicks send distinct targets for the same mixed watch link", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  Object.assign(chrome, {
    storage: {
      onChanged: { addListener: jest.fn(), removeListener: jest.fn() },
    },
  });
  chrome.runtime.onMessage.removeListener = jest.fn();
  const send = chrome.runtime.sendMessage as jest.Mock;
  send.mockResolvedValue({ ok: true, success: false });
  const observer = new Observer(() => {});
  const mixed = "https://www.youtube.com/watch?v=AAAAAAAAAAA&list=PL-example";
  for (const [tag, type, id, url] of [
    ["ytd-thumbnail", ElementTypes.VIDEO, "AAAAAAAAAAA", mixed],
    [
      "yt-lockup-view-model",
      ElementTypes.PLAYLIST,
      "PL-example",
      "https://www.youtube.com/playlist?list=PL-example",
    ],
  ] as const) {
    const el = document.createElement("a");
    document.createElement(tag).appendChild(el);
    el.href = mixed;
    const item = observer["getElementsInfo"](el, {
      type: ElementTypes.VIDEO,
      from: FromType.MAIN,
      url: "",
    })!;
    expect(item.type).toBe(type);
    const div = document.createElement("div");
    const root = createRoot(div);
    await act(async () =>
      root.render(
        createElement(TrackToolbar, {
          els: item,
          isPlayList: type === ElementTypes.PLAYLIST,
        })
      )
    );
    const button = div.querySelector<HTMLButtonElement>(".download-btn")!;
    expect(button.getAttribute("aria-label")).toBe(
      type === ElementTypes.PLAYLIST ? "Download playlist" : "Download video"
    );
    await act(async () => button.click());
    expect(send).toHaveBeenLastCalledWith({
      action: "download",
      text: { urlId: id, url, attempt: undefined, binding: undefined },
    });
    await act(async () => root.unmount());
  }
});
