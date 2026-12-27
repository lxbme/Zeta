const forms = {
  lockup: '横版适合网站导航，建议宽度至少 90 px。四周各留出图形高度的四分之一。',
  stacked: '竖版适合接近方形的版面，建议宽度至少 72 px。四周各留出版面宽度的八分之一。',
  mark: '独立图形适合头像和图标。四周各留出图形高度的四分之一，系统图标使用专用稿。',
  wordmark: '字标用于已经出现独立图形的版面。四周各留出字标高度的四分之一。'
};
const pair = document.querySelector('#pair');
const guide = document.querySelector('#guide');
const options = document.querySelectorAll('.variants button');
function select(button) {
  for (const other of options) other.setAttribute('aria-pressed', String(button === other));
  const form = button.dataset.form;
  pair.dataset.form = form;
  for (const figure of pair.querySelectorAll('figure')) {
    const color = figure.dataset.paint;
    const name = 'logos/' + form + '-' + color;
    const svg = form === 'mark' && color === 'ink' ? 'mark.svg' : name + '.svg';
    const img = figure.querySelector('img');
    img.alt = (color === 'ink' ? '黑色' : '白色') + button.textContent + '标志';
    img.src = svg;
    const [vector, raster] = figure.querySelectorAll('a');
    vector.href = svg;
    raster.href = name + '.png';
    vector.setAttribute('aria-label', img.alt + ' SVG');
    raster.setAttribute('aria-label', img.alt + ' PNG');
  }
  document.querySelector('#usage').textContent = forms[form];
}
for (const button of options) button.addEventListener('click', () => select(button));
select(options[0]);
guide.addEventListener('click', () => {
  guide.setAttribute('aria-pressed', String(pair.classList.toggle('guides')));
});

function row(group, label, links) {
  const item = document.createElement('div');
  const title = document.createElement('strong');
  title.textContent = label;
  const actions = document.createElement('div');
  actions.className = 'links';
  for (const [title, url] of Object.entries(links)) {
    const link = document.createElement('a');
    link.href = url;
    link.download = '';
    link.textContent = title;
    link.setAttribute('aria-label', label + ' ' + title);
    actions.append(link);
  }
  item.append(title, actions);
  document.getElementById(group).append(item);
}
function variants(group, title, path) {
  row(group, title, {浅色: path('light'), 深色: path('dark')});
}
for (const mode of ['light','dark']) {
  const box = document.createElement('div');
  box.className = mode === 'dark' ? 'negative' : 'positive';
  for (const [title, sizes, path] of [
    ['桌面', [16,24,32,48,64], 'desktop/' + mode + '/zeta-'],
    ['托盘', [16,20,24,32], 'tray/' + mode + '-']
  ]) {
    const line = document.createElement('div');
    line.textContent = title;
    for (const n of sizes) {
      const link = document.createElement('a');
      const img = document.createElement('img');
      img.alt = (mode === 'light' ? '浅色' : '深色') + title + ' ' + n + ' px';
      img.width = img.height = n;
      link.href = img.src = 'launcher/' + path + n + '.png';
      link.title = img.alt;
      link.download = '';
      link.append(img);
      line.append(link);
    }
    box.append(line);
  }
  document.querySelector('.miniatures').append(box);
}
variants('desktop', 'Windows · ICO', t => 'launcher/desktop/' + t + '/zeta-' + t + '.ico');
variants('desktop', 'macOS · ICNS', t => 'launcher/desktop/' + t + '/zeta-' + t + '.icns');
variants('desktop', 'Linux · SVG', t => 'launcher/desktop/' + t + '/launcher.svg');
variants('desktop', '系统托盘 · SVG', t => 'launcher/tray/' + t + '.svg');
variants('mobile', 'iOS · 1024 px', t => 'launcher/mobile/' + t + '/zeta-' + t + '-1024.png');
variants('mobile', 'Android · 前景', t => 'launcher/mobile/' + t + '/android-foreground.svg');
variants('mobile', '主屏幕 · 180 px', t => 'web/' + t + '/apple-touch-icon.png');
variants('mobile', '网页应用 · 512 px', t => 'web/' + t + '/maskable-512.png');
for (const [key, label] of Object.entries({lockup:'横版',stacked:'竖版',mark:'图形',wordmark:'字标'})) {
  row('plates', label, {单黑:'print/' + key + '-black.pdf',反白:'print/' + key + '-reverse.pdf'});
}
variants('plates', '卡片 · 90 × 54 mm', t => 'print/card-' + t + '.pdf');
variants('plates', '贴纸 · 42 × 42 mm', t => 'print/sticker-' + t + '.pdf');
variants('media', '头像 · 1024 × 1024', t => 'media/avatar-' + t + '.png');
variants('media', '封面 · 1280 × 640', t => 'media/cover-' + t + '.png');

// Browsers can ignore download on file: URLs. Keep the reference open beside the original.
if (location.protocol === 'file:') {
  document.querySelector('.proof').textContent = '打开 A4 实尺寸校样';
  for (const link of document.querySelectorAll('a[download]')) {
    link.removeAttribute('download');
    link.target = '_blank';
    link.rel = 'noopener';
  }
}
