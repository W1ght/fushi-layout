use fl_script::{ScriptConfig, ScriptSession};

fn live(html: &str) -> ScriptSession {
    let mut s = ScriptSession::new(
        html,
        ScriptConfig {
            realtime: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(s.run_document_scripts().unwrap().errors.is_empty());
    s
}

#[test]
fn transition_waits_for_delay_and_emits_events_once() {
    let mut s = live(
        r#"<style>#box{opacity:0;transition:opacity 100ms linear 20ms}#box.on{opacity:1}</style>
      <div id="box"></div><script>
      const box=document.getElementById('box');
      const log=[];
      for(const name of ['transitionrun','transitionstart','transitionend']) box.addEventListener(name,()=>log.push(name));
      setTimeout(()=>{log.push('timer@'+performance.now());box.className='on'},50);
      </script>"#,
    );
    assert_eq!(s.advance_frame(0), Ok(Some(50)));
    assert_eq!(s.advance_frame(49), Ok(Some(50)));
    assert_eq!(s.eval_script("log.join(',')").unwrap(), "");
    assert!(s.advance_frame(50).unwrap().is_some());
    assert_eq!(
        s.eval_script("log.join(',')").unwrap(),
        "timer@50,transitionrun"
    );
    s.advance_frame(120).unwrap();
    assert_eq!(
        s.eval_script("box.getAnimations()[0].currentTime").unwrap(),
        "70"
    );
    assert!(s.advance_frame(119).is_err());
    assert!(s.advance_frame(u64::MAX).is_err());
    assert_eq!(s.eval_script("performance.now()").unwrap(), "120");
    s.advance_frame(170).unwrap();
    assert_eq!(s.advance_frame(171), Ok(None));
    assert_eq!(
        s.eval_script("log.join(',')").unwrap(),
        "timer@50,transitionrun,transitionstart,transitionend"
    );
}

#[test]
fn animation_finished_promise_can_schedule_more_work() {
    let mut s = live(
        r#"<body><script>
    const log=[];
    const a=document.body.animate({opacity:[0,1]},80);
    a.finished.then(()=>{log.push('finished');setTimeout(()=>log.push('after'),15)});
    a.onfinish=()=>log.push('event');
    requestAnimationFrame(t=>log.push('raf@'+t));
    </script>"#,
    );
    s.advance_frame(20).unwrap();
    assert_eq!(s.eval_script("log.join(',')").unwrap(), "raf@16");
    s.advance_frame(80).unwrap();
    assert_eq!(
        s.eval_script("log.join(',')").unwrap(),
        "raf@16,finished,event"
    );
    assert_eq!(s.advance_frame(81), Ok(Some(95)));
    assert_eq!(s.advance_frame(95), Ok(None));
    assert_eq!(
        s.eval_script("log.join(',')").unwrap(),
        "raf@16,finished,event,after"
    );
}

#[test]
fn frame_budget_stops_an_unbounded_timer_chain() {
    let mut s = ScriptSession::new(
        "<script>setInterval(()=>{},1)</script>",
        ScriptConfig {
            realtime: true,
            settle_max_steps: 3,
            ..Default::default()
        },
    )
    .unwrap();
    s.run_document_scripts().unwrap();
    assert!(s.advance_frame(100).is_err());
    assert!(s.is_dead());
}

#[test]
fn ordinary_sessions_keep_settling_and_cannot_be_ticked() {
    let mut s = ScriptSession::new(
        "<script>setTimeout(()=>document.title='done',50)</script>",
        ScriptConfig::default(),
    )
    .unwrap();
    s.run_document_scripts().unwrap();
    assert!(s.advance_frame(100).is_err());
    assert_eq!(s.eval_script("document.title").unwrap(), "done");
}

#[test]
fn active_iterations_and_paused_animations_do_not_force_completion() {
    let mut s = live(
        r#"<style>@keyframes pulse {from{opacity:0}to{opacity:1}}
    #a{animation:pulse 100ms 3 linear}#b{animation:pulse 500ms linear paused}
    </style><div id="a"></div><div id="b"></div><script>
    const events=[];
    document.getElementById('a').addEventListener('animationiteration',e=>events.push(e.elapsedTime));
    </script>"#,
    );
    for time in [0, 50, 100, 100, 200, 300] {
        s.advance_frame(time).unwrap();
    }
    assert_eq!(s.eval_script("events.join(',')").unwrap(), "0.1,0.2");
    assert_eq!(s.advance_frame(301), Ok(None));
    assert_eq!(
        s.eval_script("document.getElementById('b').getAnimations()[0].currentTime")
            .unwrap(),
        "0"
    );
}

#[test]
fn cancelled_timers_do_not_wake_the_host() {
    let mut s = live("<script>const t=setTimeout(()=>{},20);clearTimeout(t)</script>");
    assert_eq!(s.advance_frame(0), Ok(None));
    assert_eq!(s.advance_frame(5000), Ok(None));
    assert_eq!(s.eval_script("performance.now()").unwrap(), "5000");
}
