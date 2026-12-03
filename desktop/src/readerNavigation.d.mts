export class WheelGate {
  push(event:{deltaY:number;deltaX?:number;deltaMode?:number},settings:{wheelReverse?:boolean;wheelInterval?:number;wheelThreshold?:number},now:number,viewport?:number):number;
}
export function sectionDestination(section:number,count:number,direction:number):{section:number;edge:'start'|'end'}|null;
