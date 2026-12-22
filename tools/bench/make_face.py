# make_face.py FOLDER: face.mp4 for the Face blur measurements (needs Pillow and ffmpeg):
# a made-up face, shaded, on see-through; and a film: it comes in, moves, jumps, goes, two at once
from PIL import Image, ImageDraw, ImageFilter
import math, os, sys
def face(s=600):
    im=Image.new('RGBA',(s,s),(0,0,0,0)); d=ImageDraw.Draw(im)
    e=lambda x,y,rx,ry,c:d.ellipse([(x-rx)*s,(y-ry)*s,(x+rx)*s,(y+ry)*s],fill=c)
    e(.5,.42,.36,.40,(60,38,26,255)); e(.5,1.02,.42,.22,(40,70,120,255)); d.rectangle([.41*s,.75*s,.59*s,.95*s],fill=(205,150,122,255))
    e(.5,.5,.285,.37,(228,176,146,255)); e(.21,.52,.035,.07,(214,160,130,255)); e(.79,.52,.035,.07,(214,160,130,255))
    sh=Image.new('RGBA',(s,s),(0,0,0,0)); q=ImageDraw.Draw(sh)
    E=lambda x,y,rx,ry,c:q.ellipse([(x-rx)*s,(y-ry)*s,(x+rx)*s,(y+ry)*s],fill=c)
    E(.38,.45,.085,.05,(150,95,75,170)); E(.62,.45,.085,.05,(150,95,75,170)); E(.535,.55,.03,.11,(170,115,92,120)); E(.5,.64,.06,.022,(120,70,55,190))
    E(.36,.62,.07,.05,(235,140,120,90)); E(.64,.62,.07,.05,(235,140,120,90)); E(.47,.55,.02,.1,(255,215,190,140)); E(.5,.83,.12,.03,(170,115,92,120)); E(.5,.25,.18,.06,(245,205,180,120)); E(.5,.76,.07,.015,(160,100,80,120))
    im.alpha_composite(sh.filter(ImageFilter.GaussianBlur(s*.014))); d=ImageDraw.Draw(im)
    for x in(.38,.62):
        e(x,.46,.058,.026,(250,248,245,255)); e(x,.46,.025,.026,(80,55,35,255)); e(x,.46,.012,.013,(10,8,8,255)); e(x-.008,.452,.005,.005,(255,255,255,255))
        d.arc([(x-.06)*s,(.425)*s,(x+.06)*s,(.49)*s],190,350,fill=(50,30,22,255),width=int(s*.008)); d.arc([(x-.08)*s,(.375)*s,(x+.08)*s,(.46)*s],205,335,fill=(58,36,24,255),width=int(s*.018))
    for x in(.475,.525): e(x,.642,.012,.007,(95,50,40,255))
    e(.5,.722,.085,.026,(186,88,84,255)); d.line([.415*s,.72*s,.585*s,.72*s],fill=(110,45,45,255),width=int(s*.006))
    d.pieslice([.2*s,.02*s,.8*s,.52*s],180,360,fill=(60,38,26,255)); d.polygon([(.27*s,.27*s),(.73*s,.27*s),(.7*s,.33*s),(.5*s,.3*s),(.3*s,.33*s)],fill=(60,38,26,255))
    return im.filter(ImageFilter.GaussianBlur(s*.0018))
if __name__=='__main__':
    import subprocess
    os.chdir(sys.argv[1])
    W,H,F=1280,720,30; f=face(600); f.save('face.png')
    p=subprocess.Popen(['ffmpeg','-v','error','-y','-f','rawvideo','-pix_fmt','rgb24','-s',f'{W}x{H}','-r',str(F),'-i','-','-c:v','libx264','-crf','14','-pix_fmt','yuv420p','face.mp4'],stdin=subprocess.PIPE)
    bg=Image.new('RGB',(W,H)); d=ImageDraw.Draw(bg)
    for y in range(H): d.line([0,y,W,y],fill=(90+y//12,110+y//14,120+y//16))
    a=f.resize((330,330),1); b=f.resize((240,240),1)
    for n in range(F*24):
        t=n/F; im=bg.copy()
        def put(g,x,y): im.paste(g,(int(x),int(y)),g)
        if t<2: pass                                              # nobody
        elif t<8: put(a,min((t-2)*260-330,300),190)                # comes in, stands
        elif t<14: put(a,300+300*math.sin((t-8)*1.6),190+80*math.sin((t-8)*2.3))  # moves about
        elif t<18: put(a,(80,820,450,700)[int(t-14)],(100,300,60,330)[int(t-14)]) # jumps every second
        elif t<22: put(a,200,150); put(b,820,250+60*math.sin(t*2))                 # two
        ImageDraw.Draw(im).rectangle([0,0,int(W*t/24),6],fill=(255,255,255))      # where the film is
        p.stdin.write(im.tobytes())
    p.stdin.close(); p.wait()
