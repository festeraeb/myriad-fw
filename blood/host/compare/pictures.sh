# pictures.sh : the part of compare.sh and times.sh that makes the pictures to look at: patterns, nothing from a camera.
# 20 PNG files in the folder $PICTURES, unless it is there.
make_pictures() {
    local k=0 from
    [ -e "$PICTURES/019.png" ] && return
    mkdir -p "$PICTURES"
    for from in testsrc2=s=1280x720 smptehdbars=s=1920x1080 mandelbrot=s=640x480 rgbtestsrc=s=500x333 yuvtestsrc=s=320x240 pal75bars=s=720x576 \
        sierpinski=s=600x450 haldclutsrc=6 zoneplate=s=800x600:kx2=20:ky2=20 color=c=red:s=300x300 \
        gradients=s=640x640:seed={1,2,3}:n=6 gradients=s=1000x400:seed={4,5}:type=circular cellauto=s=320x240:rule=30 \
        life=s=320x240:seed=7:mold=10:life_color=yellow:death_color=blue testsrc=s=2000x1500 \
        color=c=gray:s=640x480,noise=alls=100:all_seed=3 color=c=black:s=640x480,drawbox=x=200:y=100:w=150:h=220:color=blue:t=fill,drawbox=x=30:y=300:w=100:h=90:color=red:t=fill; do
        # one picture after some of them, where things move
        ffmpeg -v error -y -f lavfi -i "$from" -vf "select=gte(n\\,3)" -frames:v 1 "$PICTURES/$(printf %03d $k).png" || exit 1
        k=$((k + 1))
    done
}
