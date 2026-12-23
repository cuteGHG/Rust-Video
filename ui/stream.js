// Empfängt JPEG-Bilder und quittiert jedes: langsame Verbindungen lassen Bilder aus, statt nachzuhinken.
export function stream(canvas, feed, key, onState = () => {}) {
  const ctx = canvas.getContext('2d');
  let last = 0;
  (function connect() {
    const ws = new WebSocket(`ws://${location.host}/stream/${feed}?k=${encodeURIComponent(key())}`);
    ws.binaryType = 'blob';
    ws.onmessage = async e => {
      try {
        const img = await createImageBitmap(e.data);
        if (canvas.width !== img.width) { canvas.width = img.width; canvas.height = img.height; }
        ctx.drawImage(img, 0, 0);
        img.close();
        if (!last) onState(true);
        last = Date.now();
      } catch { /* defektes Bild auslassen */ }
      if (ws.readyState === 1) ws.send('ok');
    };
    ws.onclose = () => { last = 0; onState(false); setTimeout(connect, 1000); };
  })();
}
