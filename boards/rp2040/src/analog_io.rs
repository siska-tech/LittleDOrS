use embassy_rp::pac::{ADC, IO_BANK0, PADS_BANK0, PWM};
use embassy_time::Instant;
use littledors_runtime::resources::{Id, Leases};
use littledors_sdk::{INVALID, IO, resource};

pub fn pin<const N: usize>(leases: &Leases<N>, owner: u32, token: u32, kind: u8) -> Option<u8> {
    let mut claims = leases.binding_claims(owner, token);
    let Id(actual, _) = claims.next()?;
    let Id(resource::GPIO, pin) = claims.next()? else {
        return None;
    };
    (actual == kind).then_some(pin)
}

pub fn prepare_pwm(pin: u8) {
    let channel = PWM.ch(usize::from((pin / 2) % 8));
    channel.csr().write_value(Default::default());
    channel.cc().write_value(Default::default());
    channel.div().write(|reg| reg.set_int(1));
    super::prepare_gpio(usize::from(pin));
}

pub fn set_pwm(pin: u8, period: u16, high: u16) -> i32 {
    if high > period {
        return INVALID;
    }
    let channel = PWM.ch(usize::from((pin / 2) % 8));
    let gpio = IO_BANK0.gpio(usize::from(pin));
    // Disconnect the output while changing the slice configuration.
    gpio.ctrl().write(|reg| reg.set_funcsel(5));
    channel.csr().write_value(Default::default());
    if period != 0 {
        channel.ctr().write(|reg| reg.set_ctr(0));
        channel.top().write(|reg| reg.set_top(period - 1));
        channel.cc().write(|reg| {
            if pin.is_multiple_of(2) {
                reg.set_a(high);
            } else {
                reg.set_b(high);
            }
        });
        channel.csr().write(|reg| reg.set_en(true));
        gpio.ctrl().write(|reg| reg.set_funcsel(4));
    }
    0
}

pub fn prepare_adc(pin: u8) {
    super::reset_gpio(usize::from(pin));
    PADS_BANK0.gpio(usize::from(pin)).modify(|reg| {
        reg.set_od(true);
        #[cfg(littledors_rp2350)]
        reg.set_iso(false);
    });
}

fn adc_ready() -> bool {
    let start = Instant::now().as_micros();
    while !ADC.cs().read().ready() {
        if Instant::now().as_micros() - start >= 100 {
            return false;
        }
    }
    true
}

pub fn read_adc(pin: u8) -> Result<u16, i32> {
    ADC.cs().write(|reg| {
        reg.set_en(true);
        reg.set_ainsel(pin - 26);
    });
    let result = if adc_ready() {
        ADC.cs().modify(|reg| reg.set_start_once(true));
        if adc_ready() && !ADC.cs().read().err() {
            Ok(ADC.result().read().result())
        } else {
            Err(IO)
        }
    } else {
        Err(IO)
    };
    ADC.cs().write_value(Default::default());
    result
}

pub fn release<const N: usize>(leases: &Leases<N>, owner: u32, token: u32) {
    if let Some(pin) = pin(leases, owner, token, resource::PWM) {
        super::reset_gpio(usize::from(pin));
        PWM.ch(usize::from((pin / 2) % 8))
            .csr()
            .write_value(Default::default());
    } else if let Some(pin) = pin(leases, owner, token, resource::ADC) {
        ADC.cs().write_value(Default::default());
        super::reset_gpio(usize::from(pin));
    }
}
