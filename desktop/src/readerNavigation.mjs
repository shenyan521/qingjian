/** Wheel direction and rate limiting, shared by HTML and PDF pages. */
export class WheelGate {
  accumulated=0;
  direction=0;
  last=-Infinity;
  push(event,settings,now,viewport=800) {
    const primary=Math.abs(event.deltaY)>=Math.abs(event.deltaX||0)?event.deltaY:event.deltaX;
    const pixels=primary*(event.deltaMode===1?16:event.deltaMode===2?viewport:1)*(settings.wheelReverse?-1:1);
    const direction=Math.sign(pixels);
    if(!direction)return 0;
    if(direction!==this.direction){this.accumulated=0;this.direction=direction;this.last=-Infinity;}
    if(now-this.last<(settings.wheelInterval??280))return 0;
    this.accumulated+=pixels;
    if(Math.abs(this.accumulated)<(settings.wheelThreshold??35))return 0;
    this.accumulated=0;this.last=now;
    return direction;
  }
}

export function sectionDestination(section,count,direction) {
  const next=section+direction;
  return next>=0&&next<count?{section:next,edge:direction<0?'end':'start'}:null;
}
