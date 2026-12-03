export interface ReaderSettings {
  paper: string; font: string; customFont: string; fontSize: number; fontWeight: number;
  lineHeight: number; paragraphSpacing: number; letterSpacing: number;
  margin: number; top: number; bottom: number;
  mode: 'paginated' | 'scrolled'; scrollChapters: 'single' | 'continuous'; paging: 'snap'; cols: 1 | 2 | 'auto';
  indent: 'auto' | '1' | '0'; justify: 'auto' | '1' | '0'; compress: boolean; texture: string;
  customColors: boolean; backgroundColor: string; textColor: string; brightness: number;
  animated: boolean; wheelPaging: boolean; wheelReverse: boolean; wheelThreshold: number;
  wheelInterval: number; clickToTurn: boolean; keyboardPaging: boolean; autoNextChapter: boolean;
  showProgress: boolean; showClock: boolean;
  pdfScale: 'width' | 'page' | 'custom'; pdfZoom: number;
}

export const READER_DEFAULTS: ReaderSettings = {
  paper: 'kami', font: 'serif', customFont: '', fontSize: 21, fontWeight: 400,
  lineHeight: 1.95, paragraphSpacing: 0.65, letterSpacing: 0,
  margin: 68, top: 40, bottom: 44, mode: 'paginated', scrollChapters: 'single', paging: 'snap', cols: 1,
  indent: 'auto', justify: 'auto', compress: true, texture: '',
  customColors: false, backgroundColor: '#f8f5f0', textColor: '#3d3933', brightness: 100,
  animated: true, wheelPaging: true, wheelReverse: false, wheelThreshold: 35, wheelInterval: 280,
  clickToTurn: true, keyboardPaging: true, autoNextChapter: true,
  showProgress: true, showClock: false, pdfScale: 'width', pdfZoom: 100,
};

export function readerSettings(value?: Partial<ReaderSettings>): ReaderSettings {
  return { ...READER_DEFAULTS, ...value };
}
