  const intrinsicPromise = global.Promise;
  // 播放由宿主处理。成功表示请求已入队，脚本没有播放器或资源权限。
  class HTMLMediaElement extends HTMLElement {
    play() {
      const accepted = native.playMedia(thisId(this));
      return new intrinsicPromise((resolve, reject) => {
        if (accepted) resolve();
        else reject(new DOMException('Playback requires an allowed host action', 'NotAllowedError'));
      });
    }
    get paused() { thisId(this); return true; }
    get ended() { thisId(this); return false; }
    get readyState() { thisId(this); return 0; }
    canPlayType() { thisId(this); return ''; }
  }
  class HTMLAudioElement extends HTMLMediaElement {}
  class HTMLVideoElement extends HTMLMediaElement {}
  function Audio(src) {
    if (!new.target) throw new intrinsicTypeError('Use new Audio()');
    const id = domResult(native.createElem('audio'));
    native.setAttr(id, 'preload', 'auto');
    if (src !== undefined) native.setAttr(id, 'src', intrinsicString(src));
    return wrapNode(id);
  }
  Audio.prototype = HTMLAudioElement.prototype;

  global.HTMLMediaElement = HTMLMediaElement;
  global.HTMLAudioElement = HTMLAudioElement;
  global.HTMLVideoElement = HTMLVideoElement;
  global.Audio = Audio;
