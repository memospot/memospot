/*
 * File drop replay (Linux only).
 *
 * WebKitGTK withholds dropped files from the page, so Memospot takes file
 * drops natively and calls `__memospotDropFiles` with their contents. The
 * files are replayed as a drop event where the drag last hovered.
 */
(() => {
    if (globalThis.__memospotDropFiles) {
        return;
    }
    let x = 0;
    let y = 0;
    document.addEventListener(
        "dragover",
        (event) => {
            x = event.clientX;
            y = event.clientY;
        },
        true
    );
    globalThis.__memospotDropFiles = ({ files, text }) => {
        const transfer = new DataTransfer();
        for (const file of files) {
            const bytes = Uint8Array.from(atob(file.base64), (c) => c.charCodeAt(0));
            transfer.items.add(new File([bytes], file.name, { type: file.mime }));
        }
        if (text) {
            transfer.setData("text/plain", text);
        }
        (document.elementFromPoint(x, y) ?? document.body).dispatchEvent(
            new DragEvent("drop", {
                bubbles: true,
                cancelable: true,
                composed: true,
                clientX: x,
                clientY: y,
                dataTransfer: transfer
            })
        );
    };
})();
