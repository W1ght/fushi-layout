// 仅在实时会话装入动画垫片的宿主入口。只处理当前时刻已发生的状态变化。
function sample() {
  restBase = seen;
  sync();
  const list = sortedRegistry();
  let running = false;
  for (let i = 0; i < list.length; i++) {
    const anim = list[i];
    const r = rec(anim);
    const state = playState(r);
    if (state === 'idle') continue;
    if (state === 'finished') {
      if (r.holdTime === null) r.holdTime = r.rate > 0 ? effectEnd(r) : 0;
      notifyFinished(anim);
      continue;
    }
    if (r.kind === 'transition' && !r.runDispatched) {
      r.runDispatched = true;
      queueCssEvent(r, 'transitionrun');
    }
    const time = currentTime(r);
    if (time !== null && r.effectRec !== null && time >= r.effectRec.timing.delay &&
        (r.kind === 'css' || r.kind === 'transition') && !r.startDispatched) {
      r.startDispatched = true;
      queueCssEvent(r, r.kind === 'css' ? 'animationstart' : 'transitionstart');
    }
    if (r.kind === 'css' && r.effectRec !== null && r.effectRec.target !== null) {
      const t = r.effectRec.timing;
      const current = computeTiming(t, time, r.rate);
      if (current.phase === 'active') {
        const k = current.currentIteration;
        if (r.lastIteration !== undefined && r.lastIteration !== k) {
          const elapsed = (mathMax(k, r.lastIteration) - t.iterationStart) * timingDuration(t);
          const event = new AnimationEvent('animationiteration', {
            animationName: r.name, elapsedTime: elapsed / 1000, bubbles: true, pseudoElement: ''
          });
          queueEvent(r.effectRec.target, event, null);
        }
        r.lastIteration = k;
      }
    }
    if (state === 'running' && r.rate !== 0 && r.startTime !== null) running = true;
  }
  // 事件及 finished 的微任务可能启动新动画，下一帧再确认是否空闲。
  return running || pendingEvents.length > 0 ? '1' : '0';
}
